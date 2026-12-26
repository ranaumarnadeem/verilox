// SPDX-License-Identifier: Apache-2.0
//! Python bindings: compiled designs stay in Rust behind handles, queries
//! return small value objects

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

mod clocks;
mod expr;
mod ty;

use pyo3::exceptions::{PyKeyError, PyOSError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyDict;
use verilox::analysis::{self, Node, NodeRef, Origin, SignalBits};
use verilox::diag::Severity;
use verilox::elab::ir::Edge;
use verilox::elab::{self, Direction, InstanceId, SignalId};
use verilox::rewrite::RewriteError;
use verilox::span::{SourceDb, Span};
use verilox::syntax::{Define, KeywordVersion};
use verilox::value::LogicVec;
use verilox::Compiled;

use clocks::{ClockDomain, Crossing, ScanChain, TestIssue};
use expr::Expr;
use ty::{Member, Type};

/// A diagnostic with its location.
#[pyclass(module = "verilox", frozen)]
#[derive(Clone)]
struct Diagnostic {
    #[pyo3(get)]
    code: String,
    #[pyo3(get)]
    severity: &'static str,
    #[pyo3(get)]
    message: String,
    #[pyo3(get)]
    file: String,
    #[pyo3(get)]
    line: u32,
    #[pyo3(get)]
    column: u32,
    #[pyo3(get)]
    notes: Vec<String>,
    rendered: String,
}

#[pymethods]
impl Diagnostic {
    fn __str__(&self) -> String {
        self.rendered.clone()
    }

    fn __repr__(&self) -> String {
        format!(
            "<Diagnostic {} {}:{}:{} {}>",
            self.code, self.file, self.line, self.column, self.message
        )
    }
}

/// Where something is declared or written in the source.
#[pyclass(module = "verilox", frozen, get_all, eq, hash)]
#[derive(Clone, PartialEq, Eq, Hash)]
struct Location {
    file: String,
    line: u32,
    column: u32,
}

#[pymethods]
impl Location {
    fn __str__(&self) -> String {
        format!("{}:{}:{}", self.file, self.line, self.column)
    }

    fn __repr__(&self) -> String {
        format!("<Location {}>", self.__str__())
    }
}

fn location(db: &SourceDb, span: Span) -> Location {
    let l = db.location(span);
    Location {
        file: l.name,
        line: l.pos.line,
        column: l.pos.col,
    }
}

fn diagnostic(db: &SourceDb, d: &verilox::diag::Diagnostic) -> Diagnostic {
    let loc = db.location(d.span);
    Diagnostic {
        code: d.code.as_str().to_string(),
        severity: match d.severity() {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
        },
        message: d.message.clone(),
        file: loc.name,
        line: loc.pos.line,
        column: loc.pos.col,
        notes: d.notes.iter().map(|n| n.message.clone()).collect(),
        rendered: d.render(db),
    }
}

/// A port of an instance.
#[pyclass(module = "verilox", frozen, get_all)]
struct Port {
    name: String,
    direction: &'static str,
    width: Option<u32>,
    data_type: Option<Py<Type>>,
    location: Location,
}

#[pymethods]
impl Port {
    fn __repr__(&self) -> String {
        format!("<Port {} {}>", self.direction, self.name)
    }
}

/// A net or variable of an instance.
#[pyclass(module = "verilox", frozen, get_all)]
struct Signal {
    name: String,
    path: String,
    kind: &'static str,
    r#type: String,
    data_type: Py<Type>,
    width: u32,
    signed: bool,
    location: Location,
}

#[pymethods]
impl Signal {
    fn __repr__(&self) -> String {
        format!("<Signal {} {}>", self.path, self.r#type)
    }
}

/// What a port of an instance is connected to.
#[pyclass(module = "verilox", frozen, get_all)]
struct Connection {
    port: String,
    value: Option<String>,
    expr: Option<Py<Expr>>,
}

#[pymethods]
impl Connection {
    fn __repr__(&self) -> String {
        let value = self.value.as_deref().unwrap_or("");
        format!("<Connection .{}({value})>", self.port)
    }
}

/// One instance of the elaborated hierarchy. Its attributes are read from
/// the design when asked for.
#[pyclass(module = "verilox", frozen)]
struct Instance {
    design: Py<Design>,
    id: InstanceId,
}

impl Instance {
    fn read<T>(&self, f: impl FnOnce(&Compiled, &elab::Instance) -> T) -> T {
        let c = &self.design.get().c;
        f(c, &c.design[self.id])
    }

    fn params<'py>(&self, py: Python<'py>, local: bool) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        self.read(|_, inst| {
            for p in inst.params.iter().filter(|p| p.local == local) {
                d.set_item(&p.name, p.value.display())?;
            }
            Ok(d)
        })
    }
}

#[pymethods]
impl Instance {
    #[getter]
    fn path(&self) -> String {
        self.read(|_, inst| inst.path.clone())
    }

    #[getter]
    fn name(&self) -> String {
        self.read(|_, inst| inst.name.clone())
    }

    #[getter]
    fn definition(&self) -> String {
        self.read(|_, inst| inst.definition.clone())
    }

    #[getter]
    fn kind(&self) -> &'static str {
        self.read(|_, inst| inst.kind.as_str())
    }

    #[getter]
    fn parent(&self) -> Option<String> {
        self.read(|c, inst| inst.parent.map(|p| c.design[p].path.clone()))
    }

    #[getter]
    fn children(&self) -> Vec<String> {
        self.read(|c, inst| {
            let children = inst.children.iter();
            children.map(|id| c.design[*id].path.clone()).collect()
        })
    }

    #[getter]
    fn ports(&self, py: Python<'_>) -> PyResult<Vec<Port>> {
        self.read(|c, inst| {
            let all = inst.ports.iter();
            all.map(|p| port(py, &c.db, p)).collect()
        })
    }

    #[getter]
    fn signals(&self, py: Python<'_>) -> PyResult<Vec<Signal>> {
        self.read(|c, inst| {
            let all = inst.signals.iter();
            all.map(|s| signal(py, &c.db, inst, s)).collect()
        })
    }

    /// Port connections in port order, as values in the parent.
    #[getter]
    fn connections(&self, py: Python<'_>) -> PyResult<Vec<Connection>> {
        self.read(|c, inst| {
            let all = inst.connections.iter();
            all.map(|x| {
                let node = x.expr.as_ref().map(NodeRef::from);
                let value = node.as_ref().map(|n| text(&c.design, n));
                let expr = node.map(|n| Py::new(py, Expr::new(self.design.clone_ref(py), n)));
                Ok(Connection {
                    port: x.port.to_string(),
                    value,
                    expr: expr.transpose()?,
                })
            })
            .collect()
        })
    }

    /// What the assignments and procedural blocks of this instance drive.
    #[getter]
    fn drivers(&self, py: Python<'_>) -> Vec<Driver> {
        self.read(|c, _| {
            let drivers = analysis::process_drivers(&c.design, self.id);
            let drivers = drivers.iter();
            drivers.map(|d| driver(py, &self.design, d)).collect()
        })
    }

    /// The module that holds the children and drivers of this instance, in a
    /// design compiled with `expand=False`.
    #[getter]
    fn module(&self) -> Option<String> {
        self.read(|c, inst| inst.module.map(|m| c.design[m].path.clone()))
    }

    /// Where the instance is written, or its definition for a top.
    #[getter]
    fn location(&self) -> Location {
        self.read(|c, inst| location(&c.db, inst.span))
    }

    /// Parameters overridable from outside, in declaration order.
    #[getter]
    fn parameters<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        self.params(py, false)
    }

    /// Local parameters, in declaration order.
    #[getter]
    fn localparams<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        self.params(py, true)
    }

    fn __repr__(&self) -> String {
        self.read(|_, inst| format!("<Instance {} ({})>", inst.path, inst.definition))
    }
}

fn total_width(t: &elab::Ty) -> u32 {
    t.unpacked_sizes()
        .iter()
        .fold(t.width(), |w, &n| w.saturating_mul(n))
}

fn signal(
    py: Python<'_>,
    db: &SourceDb,
    inst: &elab::Instance,
    s: &elab::Signal,
) -> PyResult<Signal> {
    Ok(Signal {
        name: s.name.clone(),
        path: format!("{}.{}", inst.path, s.name),
        kind: s.kind.as_str(),
        r#type: s.ty.display(),
        data_type: Py::new(py, Type::from(&s.ty))?,
        width: total_width(&s.ty),
        signed: s.ty.signed,
        location: location(db, s.span),
    })
}

fn port(py: Python<'_>, db: &SourceDb, p: &elab::Port) -> PyResult<Port> {
    let ty = p.ty.as_ref();
    Ok(Port {
        name: p.name.clone(),
        direction: p.direction.as_str(),
        width: ty.map(total_width),
        data_type: ty.map(|t| Py::new(py, Type::from(t))).transpose()?,
        location: location(db, p.span),
    })
}

/// A preprocessed, parsed and elaborated design.
#[pyclass(module = "verilox", frozen)]
struct Design {
    c: Compiled,
    /// Instances sorted by path, then in creation order.
    instances: OnceLock<Vec<InstanceId>>,
    /// Signal indices sorted by name, of the instances signals were looked
    /// up in.
    signals: Mutex<HashMap<InstanceId, Vec<usize>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Design {
    fn instance_id(&self, path: &str) -> Option<InstanceId> {
        let d = &self.c.design;
        let by_path = self.instances.get_or_init(|| {
            let mut ids: Vec<InstanceId> = d.instances().map(|(id, _)| id).collect();
            ids.sort_by(|a, b| d[*a].path.cmp(&d[*b].path));
            ids
        });
        let at = by_path.partition_point(|id| d[*id].path.as_str() < path);
        by_path.get(at).copied().filter(|id| d[*id].path == path)
    }

    fn find_signal(&self, path: &str) -> Option<SignalId> {
        let mut signals = lock(&self.signals);
        path.rmatch_indices('.').find_map(|(dot, _)| {
            let id = self.instance_id(&path[..dot])?;
            let all = &self.c.design[id].signals;
            let by_name = signals.entry(id).or_insert_with(|| {
                let mut order: Vec<usize> = (0..all.len()).collect();
                order.sort_by(|a, b| all[*a].name.cmp(&all[*b].name));
                order
            });
            // Of signals with the same name, the last one.
            let name = &path[dot + 1..];
            let after = by_name.partition_point(|i| all[*i].name.as_str() <= name);
            let index = *by_name.get(after.checked_sub(1)?)?;
            (all[index].name == name).then(|| SignalId::new(id, index))
        })
    }

    fn signal_id(&self, path: &str) -> PyResult<SignalId> {
        self.find_signal(path)
            .ok_or_else(|| PyKeyError::new_err(format!("no signal '{path}' in the design")))
    }

    fn bits(&self, text: &str) -> PyResult<SignalBits> {
        analysis::internal::find_bits(&self.c.design, text, &|path| self.find_signal(path))
            .ok_or_else(|| PyKeyError::new_err(format!("no signal or bits '{text}' in the design")))
    }

    fn width(&self, bits: SignalBits) -> u32 {
        let signals = &self.c.design[bits.signal.instance()].signals;
        let ty = signals.get(bits.signal.index()).map(|s| &s.ty);
        let all = ty.map_or(0, analysis::internal::total_width);
        bits.width.min(all.saturating_sub(bits.lsb))
    }

    /// The names of bits, or of their signals.
    fn names(&self, all: &[SignalBits], bits: bool) -> Vec<String> {
        let design = &self.c.design;
        if bits {
            return all.iter().map(|b| b.name(design)).collect();
        }
        let signals: BTreeSet<SignalId> = all.iter().map(|b| b.signal).collect();
        signals.into_iter().map(|s| path(design, s)).collect()
    }

    fn loc(&self) -> impl Fn(Span) -> String + '_ {
        |s| {
            let l = self.c.db.location(s);
            format!("{}:{}:{}", l.name, l.pos.line, l.pos.col)
        }
    }
}

#[pymethods]
impl Design {
    /// Diagnostics of preprocessing, parsing and elaboration.
    #[getter]
    fn diagnostics(&self) -> Vec<Diagnostic> {
        self.c
            .diagnostics
            .iter()
            .map(|d| diagnostic(&self.c.db, d))
            .collect()
    }

    /// Whether any diagnostic is an error.
    #[getter]
    fn has_errors(&self) -> bool {
        self.c.has_errors()
    }

    /// Paths of the top instances.
    #[getter]
    fn tops(&self) -> Vec<String> {
        let d = &self.c.design;
        d.tops.iter().map(|t| d[*t].path.clone()).collect()
    }

    /// Whether the design holds every instance; see `expand` of `compile`.
    #[getter]
    fn expanded(&self) -> bool {
        self.c.design.expanded
    }

    /// Every instance, parents before children.
    fn instances(slf: &Bound<'_, Self>) -> Vec<Instance> {
        let ids = slf.get().c.design.preorder();
        ids.into_iter()
            .map(|id| Instance {
                design: slf.clone().unbind(),
                id,
            })
            .collect()
    }

    /// The instance at a hierarchical path, or `None`.
    fn instance(slf: &Bound<'_, Self>, path: &str) -> Option<Instance> {
        Some(Instance {
            id: slf.get().instance_id(path)?,
            design: slf.clone().unbind(),
        })
    }

    /// The signal at a hierarchical path, such as `top.u0.y`.
    fn signal(&self, py: Python<'_>, path: &str) -> PyResult<Signal> {
        let id = self.signal_id(path)?;
        let inst = &self.c.design[id.instance()];
        inst.signals
            .get(id.index())
            .map(|s| signal(py, &self.c.db, inst, s))
            .ok_or_else(|| PyKeyError::new_err(path.to_string()))?
    }

    /// The elaborated design as JSON.
    fn to_json(&self, py: Python<'_>) -> String {
        py.detach(|| elab::to_json(&self.c.design))
    }

    /// The elaborated design as readable text.
    fn to_text(&self, py: Python<'_>) -> String {
        py.detach(|| elab::to_text(&self.c.design))
    }

    /// The sources as normalized Verilog.
    fn emit(&self, py: Python<'_>) -> String {
        py.detach(|| {
            let library = self.c.library();
            let units = library.units.iter().filter(|u| !u.library);
            units.map(|u| verilox::codegen::emit(&u.root)).collect()
        })
    }

    /// The elaborated design in Verilog: one module per parameter set with
    /// generate blocks flattened.
    fn emit_elaborated(&self, py: Python<'_>) -> Verilog {
        let c = &self.c;
        let out = py.detach(|| verilox::codegen::emit_elaborated(&c.design, &c.library()));
        let diagnostics = out.diagnostics.iter();
        Verilog {
            diagnostics: diagnostics.map(|d| diagnostic(&self.c.db, d)).collect(),
            text: out.text,
        }
    }

    /// The elaborated design in RTLIL, which Yosys reads with `read_rtlil`.
    fn emit_rtlil(&self, py: Python<'_>) -> Rtlil {
        let out = py.detach(|| verilox::codegen::emit_rtlil(&self.c.design));
        let diagnostics = out.diagnostics.iter();
        Rtlil {
            diagnostics: diagnostics.map(|d| diagnostic(&self.c.db, d)).collect(),
            text: out.text,
        }
    }

    /// Runs the dataflow analysis.
    fn dataflow(slf: &Bound<'_, Self>) -> PyResult<Dataflow> {
        let c = &slf.get().c;
        if !c.design.expanded {
            return Err(PyValueError::new_err(
                "dataflow needs every instance: compile without expand=False",
            ));
        }
        Ok(Dataflow {
            design: slf.clone().unbind(),
            df: slf.py().detach(|| c.dataflow()),
        })
    }

    fn __repr__(&self) -> String {
        format!("<Design tops={:?}>", self.tops())
    }
}

/// A design in RTLIL, with what has no RTLIL form.
#[pyclass(module = "verilox", frozen, get_all)]
struct Rtlil {
    text: String,
    diagnostics: Vec<Diagnostic>,
}

#[pymethods]
impl Rtlil {
    fn __repr__(&self) -> String {
        format!("<Rtlil {} diagnostics>", self.diagnostics.len())
    }
}

/// The elaborated design in Verilog, with what the output cannot represent.
#[pyclass(module = "verilox", frozen, get_all)]
struct Verilog {
    text: String,
    diagnostics: Vec<Diagnostic>,
}

#[pymethods]
impl Verilog {
    fn __repr__(&self) -> String {
        format!("<Verilog {} diagnostics>", self.diagnostics.len())
    }
}

/// A driver of a bit range of a signal.
#[pyclass(module = "verilox", frozen)]
struct Driver {
    #[pyo3(get)]
    signal: String,
    #[pyo3(get)]
    path: String,
    #[pyo3(get)]
    lsb: u32,
    #[pyo3(get)]
    width: u32,
    #[pyo3(get)]
    kind: &'static str,
    #[pyo3(get)]
    origin: &'static str,
    #[pyo3(get)]
    value: String,
    #[pyo3(get)]
    reads: Vec<String>,
    #[pyo3(get)]
    location: Location,
    design: Py<Design>,
    node: NodeRef,
}

fn driver(py: Python<'_>, owner: &Py<Design>, d: &analysis::Driver) -> Driver {
    let c = &owner.get().c;
    let design = &c.design;
    let reads = d.value.signals().into_iter();
    Driver {
        signal: analysis::signal_name(design, d.signal, d.lsb, d.width),
        path: path(design, d.signal),
        lsb: d.lsb,
        width: d.width,
        kind: d.kind.as_str(),
        origin: match d.origin {
            Origin::Process { .. } => "process",
            Origin::PortIn { .. } | Origin::PortOut { .. } => "connection",
            Origin::Cell { .. } => "cell",
            Origin::MemoryWrite => "memory",
            Origin::External => "input",
            _ => "other",
        },
        value: text(design, &d.value),
        reads: reads.map(|s| path(design, s)).collect(),
        location: location(&c.db, d.span),
        design: owner.clone_ref(py),
        node: d.value.clone(),
    }
}

#[pymethods]
impl Driver {
    /// `value` as an expression.
    #[getter]
    fn expr(&self, py: Python<'_>) -> Expr {
        Expr::new(self.design.clone_ref(py), self.node.clone())
    }

    fn __repr__(&self) -> String {
        format!("<Driver {} <- {}>", self.signal, self.value)
    }
}

/// An inferred register.
#[pyclass(module = "verilox", frozen)]
struct Register {
    #[pyo3(get)]
    signal: String,
    #[pyo3(get)]
    clock: Option<String>,
    #[pyo3(get)]
    edge: Option<&'static str>,
    #[pyo3(get)]
    async_reset: Option<(String, String)>,
    #[pyo3(get)]
    other_resets: Vec<(String, String)>,
    #[pyo3(get)]
    sync_reset: Option<(String, String)>,
    #[pyo3(get)]
    enables: Vec<String>,
    #[pyo3(get)]
    next: String,
    #[pyo3(get)]
    location: Location,
    df: Py<Dataflow>,
    index: usize,
}

impl Register {
    fn expr(&self, py: Python<'_>, node: &NodeRef) -> Expr {
        Expr::new(self.df.get().design.clone_ref(py), node.clone())
    }

    fn inferred(&self) -> &analysis::Register {
        &self.df.get().df.registers[self.index]
    }
}

#[pymethods]
impl Register {
    /// The nets that hold its value where the design uses it.
    #[getter]
    fn nets(&self) -> Vec<String> {
        let Dataflow { df, design, .. } = self.df.get();
        let design = &design.get().c.design;
        let nets = df.nets(self.inferred()).into_iter();
        nets.map(|n| analysis::signal_name(design, n.signal, n.lsb, n.width))
            .collect()
    }

    /// `clock` as an expression.
    #[getter]
    fn clock_expr(&self, py: Python<'_>) -> Option<Expr> {
        let clock = self.inferred().clock.as_ref();
        clock.map(|c| self.expr(py, &c.value))
    }

    /// `enables` as expressions.
    #[getter]
    fn enable_exprs(&self, py: Python<'_>) -> Vec<Expr> {
        let enables = self.inferred().enables.iter();
        enables.map(|e| self.expr(py, e)).collect()
    }

    /// `next` as an expression.
    #[getter]
    fn next_expr(&self, py: Python<'_>) -> Expr {
        self.expr(py, &self.inferred().next)
    }

    fn __repr__(&self) -> String {
        format!("<Register {}>", self.signal)
    }
}

/// An inferred latch.
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct Latch {
    signal: String,
    intended: bool,
    location: Location,
}

#[pymethods]
impl Latch {
    fn __repr__(&self) -> String {
        format!("<Latch {}>", self.signal)
    }
}

/// A write port of a memory.
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct WritePort {
    clock: Option<String>,
    edge: Option<&'static str>,
    enables: Vec<String>,
    address: String,
    lsb: u32,
    width: u32,
    data: String,
}

#[pymethods]
impl WritePort {
    fn __repr__(&self) -> String {
        format!("<WritePort [{}] <- {}>", self.address, self.data)
    }
}

/// A read port of a memory.
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct ReadPort {
    address: String,
    target: String,
    synchronous: bool,
}

#[pymethods]
impl ReadPort {
    fn __repr__(&self) -> String {
        format!("<ReadPort {} <- [{}]>", self.target, self.address)
    }
}

/// An unpacked array written through run-time addresses.
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct Memory {
    signal: String,
    writes: Vec<WritePort>,
    reads: Vec<ReadPort>,
}

#[pymethods]
impl Memory {
    fn __repr__(&self) -> String {
        format!("<Memory {}>", self.signal)
    }
}

/// A state change of a state machine.
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct Transition {
    source: String,
    target: String,
    when: Vec<String>,
}

#[pymethods]
impl Transition {
    fn __repr__(&self) -> String {
        format!("<Transition {} -> {}>", self.source, self.target)
    }
}

/// A register stepping between constant states.
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct StateMachine {
    signal: String,
    states: Vec<String>,
    reset: Option<String>,
    transitions: Vec<Transition>,
}

#[pymethods]
impl StateMachine {
    fn __repr__(&self) -> String {
        format!(
            "<StateMachine {} {} states>",
            self.signal,
            self.states.len()
        )
    }
}

/// Dataflow of a design: drivers, cones, registers, state machines.
#[pyclass(module = "verilox", frozen)]
struct Dataflow {
    design: Py<Design>,
    df: analysis::Dataflow,
}

fn text(design: &elab::Design, n: &Node) -> String {
    analysis::internal::node_text(design, n)
}

fn path(design: &elab::Design, s: SignalId) -> String {
    analysis::signal_name(design, s, 0, u32::MAX)
}

fn signals(design: &Design, paths: Option<Vec<String>>) -> PyResult<BTreeSet<SignalId>> {
    let paths = paths.unwrap_or_default();
    paths.iter().map(|p| design.signal_id(p)).collect()
}

fn texts(design: &elab::Design, nodes: &[NodeRef]) -> Vec<String> {
    nodes.iter().map(|n| text(design, n)).collect()
}

fn edge(e: Edge) -> &'static str {
    match e {
        Edge::Pos => "posedge",
        Edge::Neg => "negedge",
        Edge::Both => "edge",
        Edge::Any => "any",
    }
}

#[pymethods]
impl Dataflow {
    /// Multiple drivers, latches, loops, undriven and unused signals.
    #[getter]
    fn diagnostics(&self) -> Vec<Diagnostic> {
        let d = self.design.get();
        self.df
            .diagnostics
            .iter()
            .map(|x| diagnostic(&d.c.db, x))
            .collect()
    }

    /// Drivers of a signal or of some of its bits.
    fn drivers(&self, py: Python<'_>, signal: &str) -> PyResult<Vec<Driver>> {
        let bits = self.design.get().bits(signal)?;
        let drivers = self.df.drivers_of_bits(bits);
        Ok(drivers.map(|x| driver(py, &self.design, x)).collect())
    }

    /// Drivers whose value reads a signal or some of its bits.
    fn readers(&self, py: Python<'_>, signal: &str) -> PyResult<Vec<Driver>> {
        let bits = self.design.get().bits(signal)?;
        let readers = self.df.readers_of_bits(bits);
        Ok(readers.map(|x| driver(py, &self.design, x)).collect())
    }

    /// Inputs, register outputs and undriven signals that a signal or some
    /// of its bits depend on through combinational logic.
    #[pyo3(signature = (signal, *, bits = false, stop = None))]
    fn fan_in(&self, signal: &str, bits: bool, stop: Option<Vec<String>>) -> PyResult<Vec<String>> {
        let d = self.design.get();
        let cone = self.df.fan_in_bits(d.bits(signal)?, &signals(d, stop)?);
        Ok(d.names(&cone.bits, bits))
    }

    /// Top-level outputs and registers that a signal or some of its bits
    /// reach.
    #[pyo3(signature = (signal, *, bits = false, stop = None))]
    fn fan_out(
        &self,
        signal: &str,
        bits: bool,
        stop: Option<Vec<String>>,
    ) -> PyResult<Vec<String>> {
        let d = self.design.get();
        let (from, stop) = (d.bits(signal)?, signals(d, stop)?);
        let reached = self.df.fan_out_bits(&d.c.design, from, &stop);
        Ok(d.names(&reached, bits))
    }

    /// The drivers by which a value gets from one signal to another.
    #[pyo3(signature = (source, target, *, registers = false))]
    fn path(
        &self,
        py: Python<'_>,
        source: &str,
        target: &str,
        registers: bool,
    ) -> PyResult<Option<Vec<Driver>>> {
        let d = self.design.get();
        let steps = self.df.path(d.bits(source)?, d.bits(target)?, registers);
        let step = |s: &analysis::PathStep| driver(py, &self.design, &self.df.drivers[s.driver]);
        Ok(steps.map(|s| s.iter().map(step).collect()))
    }

    /// The dataflow while some signals or bits have fixed values.
    fn with_constants(&self, py: Python<'_>, constants: &Bound<'_, PyDict>) -> PyResult<Dataflow> {
        let given = clocks::constants(self.design.get(), constants)?;
        Ok(Dataflow {
            design: self.design.clone_ref(py),
            df: py.detach(|| self.df.with_constants(&given)),
        })
    }

    /// The registers and memories that each clock loads.
    #[pyo3(signature = (*, same = Vec::new()))]
    fn clock_domains(&self, py: Python<'_>, same: Vec<Vec<String>>) -> PyResult<Vec<ClockDomain>> {
        let same = clocks::groups(self.design.get(), &same)?;
        let design = &self.design.get().c.design;
        Ok(py.detach(|| clocks::domains(design, &self.df, &same)))
    }

    /// What gets from one clock domain to another.
    #[pyo3(signature = (*, same = Vec::new()))]
    fn clock_crossings(&self, py: Python<'_>, same: Vec<Vec<String>>) -> PyResult<Vec<Crossing>> {
        let same = clocks::groups(self.design.get(), &same)?;
        let design = &self.design.get().c.design;
        Ok(py.detach(|| clocks::crossings(design, &self.df, &same)))
    }

    /// Registers whose clock or reset a scan test cannot control.
    fn test_issues(&self, py: Python<'_>) -> Vec<TestIssue> {
        let design = &self.design.get().c.design;
        py.detach(|| clocks::test_issues(design, &self.df))
    }

    /// The registers through which a bit gets to a scan output.
    fn scan_chain(&self, output: &str) -> PyResult<ScanChain> {
        let d = self.design.get();
        Ok(clocks::scan_chain(&d.c.design, &self.df, d.bits(output)?))
    }

    /// Inferred registers.
    fn registers(slf: &Bound<'_, Self>) -> Vec<Register> {
        let this = slf.get();
        let d = this.design.get();
        let design = &d.c.design;
        let reset = |r: &analysis::Reset| (text(design, &r.when), text(design, &r.value));
        let registers = this.df.registers.iter().enumerate();
        registers
            .map(|(index, r)| {
                let drv = &this.df.drivers[r.driver];
                Register {
                    signal: analysis::signal_name(design, drv.signal, drv.lsb, drv.width),
                    clock: r.clock.as_ref().map(|c| text(design, &c.value)),
                    edge: r.clock.as_ref().map(|c| edge(c.edge)),
                    async_reset: r.async_reset.as_ref().map(reset),
                    other_resets: r.other_resets.iter().map(reset).collect(),
                    sync_reset: r.sync_reset.as_ref().map(reset),
                    enables: texts(design, &r.enables),
                    next: text(design, &r.next),
                    location: location(&d.c.db, drv.span),
                    df: slf.clone().unbind(),
                    index,
                }
            })
            .collect()
    }

    /// Inferred latches.
    fn latches(&self) -> Vec<Latch> {
        let d = self.design.get();
        let latches = self.df.latches.iter();
        latches
            .map(|l| {
                let drv = &self.df.drivers[l.driver];
                Latch {
                    signal: analysis::signal_name(&d.c.design, drv.signal, drv.lsb, drv.width),
                    intended: l.intended,
                    location: location(&d.c.db, drv.span),
                }
            })
            .collect()
    }

    /// Unpacked arrays written through run-time addresses.
    fn memories(&self) -> Vec<Memory> {
        let d = self.design.get();
        let design = &d.c.design;
        let write = |w: &analysis::WritePort| WritePort {
            clock: w.clock.as_ref().map(|c| text(design, &c.value)),
            edge: w.clock.as_ref().map(|c| edge(c.edge)),
            enables: texts(design, &w.enables),
            address: text(design, &w.address),
            lsb: w.lsb,
            width: w.width,
            data: text(design, &w.data),
        };
        let read = |r: &analysis::ReadPort| ReadPort {
            address: text(design, &r.address),
            target: path(design, r.target),
            synchronous: r.synchronous,
        };
        let memories = self.df.memories.iter();
        memories
            .map(|m| Memory {
                signal: path(design, m.signal),
                writes: m.writes.iter().map(write).collect(),
                reads: m.reads.iter().map(read).collect(),
            })
            .collect()
    }

    /// State machines among the registers.
    fn state_machines(&self, py: Python<'_>) -> Vec<StateMachine> {
        let design = &self.design.get().c.design;
        let machines = py.detach(|| analysis::state_machines(design, &self.df));
        machines
            .iter()
            .map(|m| {
                let state = |v: &LogicVec| m.state_name(design, v);
                StateMachine {
                    signal: analysis::signal_name(design, m.signal, m.lsb, m.width),
                    states: m.states.iter().map(state).collect(),
                    reset: m.reset.as_ref().map(state),
                    transitions: m
                        .transitions
                        .iter()
                        .map(|t| Transition {
                            source: state(&t.source),
                            target: state(&t.target),
                            when: texts(design, &t.when),
                        })
                        .collect(),
                }
            })
            .collect()
    }

    /// The dataflow as JSON.
    fn to_json(&self, py: Python<'_>) -> String {
        let d = self.design.get();
        py.detach(|| analysis::to_json(&d.c.design, &self.df, &d.loc()))
    }

    /// The dataflow as readable text.
    fn to_text(&self, py: Python<'_>) -> String {
        let d = self.design.get();
        py.detach(|| analysis::to_text(&d.c.design, &self.df, &d.loc()))
    }

    /// The signal graph in Graphviz DOT.
    fn to_dot(&self, py: Python<'_>) -> String {
        let design = &self.design.get().c.design;
        py.detach(|| analysis::to_dot(design, &self.df))
    }
}

/// Edits to the source files of a design that keep formatting and comments.
/// A refused edit raises `ValueError` and records nothing.
#[pyclass(module = "verilox", frozen)]
struct Rewriter {
    design: Py<Design>,
    inner: Mutex<verilox::rewrite::Rewriter>,
}

impl Rewriter {
    fn edit<T: Send>(
        &self,
        py: Python<'_>,
        f: impl FnOnce(&mut verilox::rewrite::Rewriter, &Compiled) -> Result<T, RewriteError> + Send,
    ) -> PyResult<T> {
        let c = &self.design.get().c;
        py.detach(|| f(&mut lock(&self.inner), c))
            .map_err(|e| PyValueError::new_err(e.to_string()))
    }
}

#[pymethods]
impl Rewriter {
    #[new]
    fn new(design: Py<Design>) -> Rewriter {
        Rewriter {
            design,
            inner: Mutex::default(),
        }
    }

    /// Renames `old`, declared in `module`, with its references, and its
    /// connections in instances when it is a port or parameter.
    fn rename(&self, py: Python<'_>, module: &str, old: &str, new: &str) -> PyResult<()> {
        self.edit(py, |r, c| r.rename(c, module, old, new))
    }

    /// Adds a port in the header's style; `ty` is the data type text or "".
    fn add_port(
        &self,
        py: Python<'_>,
        module: &str,
        direction: &str,
        ty: &str,
        name: &str,
    ) -> PyResult<()> {
        let direction = match direction {
            "input" => Direction::In,
            "output" => Direction::Out,
            "inout" => Direction::InOut,
            "ref" => Direction::Ref,
            _ => {
                return Err(PyValueError::new_err(format!(
                    "unknown port direction '{direction}'"
                )))
            }
        };
        self.edit(py, |r, c| r.add_port(c, module, direction, ty, name))
    }

    /// Removes a port, its declaration and its named connections.
    fn remove_port(&self, py: Python<'_>, module: &str, name: &str) -> PyResult<()> {
        self.edit(py, |r, c| r.remove_port(c, module, name))
    }

    /// Inserts module items before the end of `module`.
    fn insert(&self, py: Python<'_>, module: &str, text: &str) -> PyResult<()> {
        self.edit(py, |r, c| r.insert(c, module, text))
    }

    /// Applies the edits and returns `(path, text)` for every changed file.
    /// Writes nothing; the rewriter is empty afterwards.
    fn finish(&self, py: Python<'_>) -> PyResult<Vec<(String, String)>> {
        let files = self.edit(py, |r, c| std::mem::take(r).finish(c))?;
        Ok(files
            .into_iter()
            .map(|(p, t)| (p.to_string_lossy().into_owned(), t))
            .collect())
    }
}

/// Preprocesses, parses and elaborates `files`. Design errors are
/// diagnostics on the result; an unreadable file raises `OSError`.
#[pyfunction]
#[pyo3(signature = (
    files = None,
    *,
    texts = None,
    file_lists = None,
    top = None,
    libraries = None,
    include_dirs = None,
    defines = None,
    keywords = "1800-2023",
    strict = false,
    blackbox_unknown = false,
    expand = true
))]
#[allow(clippy::too_many_arguments)] // keyword arguments of the Python function
fn compile(
    py: Python<'_>,
    files: Option<Vec<PathBuf>>,
    texts: Option<Bound<'_, PyDict>>,
    file_lists: Option<Vec<PathBuf>>,
    top: Option<Vec<String>>,
    libraries: Option<Vec<PathBuf>>,
    include_dirs: Option<Vec<PathBuf>>,
    defines: Option<BTreeMap<String, Option<String>>>,
    keywords: &str,
    strict: bool,
    blackbox_unknown: bool,
    expand: bool,
) -> PyResult<Design> {
    let keywords = KeywordVersion::from_spec(keywords)
        .ok_or_else(|| PyValueError::new_err(format!("unknown keyword set '{keywords}'")))?;
    let unreadable = |e: verilox::CompileError| PyOSError::new_err(e.to_string());
    let mut sources = verilox::Sources::default();
    let defines = defines.unwrap_or_default().into_iter();
    sources.defines = defines
        .map(|(name, value)| Define { name, value })
        .collect();
    sources.include_dirs = include_dirs.unwrap_or_default();
    for list in file_lists.unwrap_or_default() {
        sources.read_file_list(&list).map_err(unreadable)?;
    }
    sources.files.extend(files.unwrap_or_default());
    if let Some(texts) = texts {
        sources.texts = texts.items().extract()?;
    }
    sources.libraries.extend(libraries.unwrap_or_default());
    sources.keywords = keywords;
    sources.strict = strict;
    if let Some(top) = top {
        sources.tops = top;
    }
    sources.blackbox_unknown = blackbox_unknown;
    sources.expand = expand;
    let c = py
        .detach(|| verilox::compile(&sources))
        .map_err(unreadable)?;
    Ok(Design {
        c,
        instances: OnceLock::new(),
        signals: Mutex::default(),
    })
}

#[pymodule]
#[pyo3(name = "_verilox")]
fn verilox_py(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_function(wrap_pyfunction!(compile, m)?)?;
    m.add_class::<Design>()?;
    m.add_class::<Dataflow>()?;
    m.add_class::<Diagnostic>()?;
    m.add_class::<Location>()?;
    m.add_class::<Rtlil>()?;
    m.add_class::<Verilog>()?;
    m.add_class::<Instance>()?;
    m.add_class::<Connection>()?;
    m.add_class::<Port>()?;
    m.add_class::<Signal>()?;
    m.add_class::<Type>()?;
    m.add_class::<Member>()?;
    m.add_class::<Expr>()?;
    m.add_class::<Driver>()?;
    m.add_class::<Register>()?;
    m.add_class::<Latch>()?;
    m.add_class::<Memory>()?;
    m.add_class::<WritePort>()?;
    m.add_class::<ReadPort>()?;
    m.add_class::<ClockDomain>()?;
    m.add_class::<Crossing>()?;
    m.add_class::<TestIssue>()?;
    m.add_class::<ScanChain>()?;
    m.add_class::<StateMachine>()?;
    m.add_class::<Transition>()?;
    m.add_class::<Rewriter>()?;
    Ok(())
}
