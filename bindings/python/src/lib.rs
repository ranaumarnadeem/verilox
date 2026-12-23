// SPDX-License-Identifier: Apache-2.0
//! Python bindings: compiled designs stay in Rust behind handles, queries
//! return small value objects

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use pyo3::exceptions::{PyKeyError, PyOSError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyDict;
use verilox::analysis::{self, Node, Origin};
use verilox::diag::Severity;
use verilox::elab::ir::Edge;
use verilox::elab::{self, Direction, InstanceId, SignalId};
use verilox::span::{SourceDb, Span};
use verilox::syntax::{Define, KeywordVersion};
use verilox::value::LogicVec;
use verilox::Compiled;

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
#[derive(Clone)]
struct Port {
    name: String,
    direction: &'static str,
    width: Option<u32>,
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
#[derive(Clone)]
struct Signal {
    name: String,
    path: String,
    kind: &'static str,
    r#type: String,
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
#[derive(Clone)]
struct Connection {
    port: String,
    value: Option<String>,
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
    fn read<T>(&self, py: Python<'_>, f: impl FnOnce(&Compiled, &elab::Instance) -> T) -> T {
        let c = &self.design.borrow(py).c;
        f(c, &c.design[self.id])
    }

    fn params<'py>(&self, py: Python<'py>, local: bool) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        self.read(py, |_, inst| {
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
    fn path(&self, py: Python<'_>) -> String {
        self.read(py, |_, inst| inst.path.clone())
    }

    #[getter]
    fn name(&self, py: Python<'_>) -> String {
        self.read(py, |_, inst| inst.name.clone())
    }

    #[getter]
    fn definition(&self, py: Python<'_>) -> String {
        self.read(py, |_, inst| inst.definition.clone())
    }

    #[getter]
    fn kind(&self, py: Python<'_>) -> &'static str {
        self.read(py, |_, inst| inst.kind.as_str())
    }

    #[getter]
    fn parent(&self, py: Python<'_>) -> Option<String> {
        self.read(py, |c, inst| inst.parent.map(|p| c.design[p].path.clone()))
    }

    #[getter]
    fn children(&self, py: Python<'_>) -> Vec<String> {
        self.read(py, |c, inst| {
            let children = inst.children.iter();
            children.map(|id| c.design[*id].path.clone()).collect()
        })
    }

    #[getter]
    fn ports(&self, py: Python<'_>) -> Vec<Port> {
        self.read(py, |c, inst| {
            inst.ports.iter().map(|p| port(&c.db, p)).collect()
        })
    }

    #[getter]
    fn signals(&self, py: Python<'_>) -> Vec<Signal> {
        self.read(py, |c, inst| {
            let all = inst.signals.iter();
            all.map(|s| signal(&c.db, inst, s)).collect()
        })
    }

    /// Port connections in port order, as values in the parent.
    #[getter]
    fn connections(&self, py: Python<'_>) -> Vec<Connection> {
        self.read(py, |c, inst| {
            let all = inst.connections.iter();
            all.map(|x| Connection {
                port: x.port.to_string(),
                value: x.expr.as_ref().map(|e| text(&c.design, &Node::from(e))),
            })
            .collect()
        })
    }

    /// What the assignments and procedural blocks of this instance drive.
    #[getter]
    fn drivers(&self, py: Python<'_>) -> Vec<Driver> {
        self.read(py, |c, _| {
            let drivers = analysis::process_drivers(&c.design, self.id);
            drivers.iter().map(|d| driver(c, d)).collect()
        })
    }

    /// The module that holds the children and drivers of this instance, in a
    /// design compiled with `expand=False`.
    #[getter]
    fn module(&self, py: Python<'_>) -> Option<String> {
        self.read(py, |c, inst| inst.module.map(|m| c.design[m].path.clone()))
    }

    /// Where the instance is written, or its definition for a top.
    #[getter]
    fn location(&self, py: Python<'_>) -> Location {
        self.read(py, |c, inst| location(&c.db, inst.span))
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

    fn __repr__(&self, py: Python<'_>) -> String {
        self.read(py, |_, inst| {
            format!("<Instance {} ({})>", inst.path, inst.definition)
        })
    }
}

fn total_width(t: &elab::Ty) -> u32 {
    t.unpacked_sizes()
        .iter()
        .fold(t.width(), |w, &n| w.saturating_mul(n))
}

fn signal(db: &SourceDb, inst: &elab::Instance, s: &elab::Signal) -> Signal {
    Signal {
        name: s.name.clone(),
        path: format!("{}.{}", inst.path, s.name),
        kind: s.kind.as_str(),
        r#type: s.ty.display(),
        width: total_width(&s.ty),
        signed: s.ty.signed,
        location: location(db, s.span),
    }
}

fn port(db: &SourceDb, p: &elab::Port) -> Port {
    Port {
        name: p.name.clone(),
        direction: match p.direction {
            Direction::In => "input",
            Direction::Out => "output",
            Direction::InOut => "inout",
            Direction::Ref => "ref",
            Direction::Interface => "interface",
        },
        width: p.ty.as_ref().map(total_width),
        location: location(db, p.span),
    }
}

/// A preprocessed, parsed and elaborated design. Use it, and the instances
/// and dataflow made from it, on the thread that compiled it.
#[pyclass(module = "verilox", unsendable)]
struct Design {
    c: Compiled,
    /// Instances sorted by path, then in creation order.
    instances: OnceCell<Vec<InstanceId>>,
    /// Signal indices sorted by name, of the instances signals were looked
    /// up in.
    signals: RefCell<HashMap<InstanceId, Vec<usize>>>,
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

    fn signal_id(&self, path: &str) -> PyResult<SignalId> {
        let mut signals = self.signals.borrow_mut();
        path.rmatch_indices('.')
            .find_map(|(dot, _)| {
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
            .ok_or_else(|| PyKeyError::new_err(format!("no signal '{path}' in the design")))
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
        let ids = slf.borrow().c.design.preorder();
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
            id: slf.borrow().instance_id(path)?,
            design: slf.clone().unbind(),
        })
    }

    /// The signal at a hierarchical path, such as `top.u0.y`.
    fn signal(&self, path: &str) -> PyResult<Signal> {
        let id = self.signal_id(path)?;
        let inst = &self.c.design[id.instance()];
        inst.signals
            .get(id.index())
            .map(|s| signal(&self.c.db, inst, s))
            .ok_or_else(|| PyKeyError::new_err(path.to_string()))
    }

    /// The elaborated design as JSON.
    fn to_json(&self) -> String {
        elab::to_json(&self.c.design)
    }

    /// The elaborated design as readable text.
    fn to_text(&self) -> String {
        elab::to_text(&self.c.design)
    }

    /// The sources as normalized Verilog.
    fn emit(&self) -> String {
        self.c
            .library
            .units
            .iter()
            .filter(|u| !u.library)
            .map(|u| verilox::codegen::emit(&u.root))
            .collect()
    }

    /// The elaborated design in Verilog: one module per parameter set with
    /// generate blocks flattened.
    fn emit_elaborated(&self) -> Verilog {
        let out = verilox::codegen::emit_elaborated(&self.c.design, &self.c.library);
        let diagnostics = out.diagnostics.iter();
        Verilog {
            diagnostics: diagnostics.map(|d| diagnostic(&self.c.db, d)).collect(),
            text: out.text,
        }
    }

    /// The elaborated design in RTLIL, which Yosys reads with `read_rtlil`.
    fn emit_rtlil(&self) -> Rtlil {
        let out = verilox::codegen::emit_rtlil(&self.c.design);
        let diagnostics = out.diagnostics.iter();
        Rtlil {
            diagnostics: diagnostics.map(|d| diagnostic(&self.c.db, d)).collect(),
            text: out.text,
        }
    }

    /// Runs the dataflow analysis.
    fn dataflow(slf: &Bound<'_, Self>) -> PyResult<Dataflow> {
        let design = slf.borrow();
        if !design.c.design.expanded {
            return Err(PyValueError::new_err(
                "dataflow needs every instance: compile without expand=False",
            ));
        }
        Ok(Dataflow {
            design: slf.clone().unbind(),
            df: design.c.dataflow(),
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
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct Driver {
    signal: String,
    path: String,
    lsb: u32,
    width: u32,
    kind: &'static str,
    origin: &'static str,
    value: String,
    reads: Vec<String>,
    location: Location,
}

fn driver(c: &Compiled, d: &analysis::Driver) -> Driver {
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
    }
}

#[pymethods]
impl Driver {
    fn __repr__(&self) -> String {
        format!("<Driver {} <- {}>", self.signal, self.value)
    }
}

/// An inferred register.
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct Register {
    signal: String,
    clock: Option<String>,
    edge: Option<&'static str>,
    async_reset: Option<(String, String)>,
    sync_reset: Option<(String, String)>,
    enables: Vec<String>,
    next: String,
    location: Location,
}

#[pymethods]
impl Register {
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
#[pyclass(module = "verilox", unsendable)]
struct Dataflow {
    design: Py<Design>,
    df: analysis::Dataflow,
}

fn name(design: &elab::Design) -> impl Fn(SignalId, u32, u32) -> String + '_ {
    |s, lsb, w| analysis::signal_name(design, s, lsb, w)
}

fn text(design: &elab::Design, n: &Node) -> String {
    n.text(&name(design))
}

fn path(design: &elab::Design, s: SignalId) -> String {
    analysis::signal_name(design, s, 0, u32::MAX)
}

fn texts(design: &elab::Design, nodes: &[Node]) -> Vec<String> {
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
    fn diagnostics(&self, py: Python<'_>) -> Vec<Diagnostic> {
        let d = self.design.borrow(py);
        self.df
            .diagnostics
            .iter()
            .map(|x| diagnostic(&d.c.db, x))
            .collect()
    }

    /// Drivers of the signal at a hierarchical path.
    fn drivers(&self, py: Python<'_>, signal: &str) -> PyResult<Vec<Driver>> {
        let d = self.design.borrow(py);
        let sig = d.signal_id(signal)?;
        Ok(self.df.drivers_of(sig).map(|x| driver(&d.c, x)).collect())
    }

    /// Drivers whose value reads the signal at a hierarchical path.
    fn readers(&self, py: Python<'_>, signal: &str) -> PyResult<Vec<Driver>> {
        let d = self.design.borrow(py);
        let sig = d.signal_id(signal)?;
        Ok(self.df.readers_of(sig).map(|x| driver(&d.c, x)).collect())
    }

    /// Inputs, register outputs and undriven signals the signal depends on
    /// through combinational logic.
    fn fan_in(&self, py: Python<'_>, signal: &str) -> PyResult<Vec<String>> {
        let d = self.design.borrow(py);
        let sig = d.signal_id(signal)?;
        let (sources, _) = self.df.fan_in(sig);
        let design = &d.c.design;
        Ok(sources.into_iter().map(|s| path(design, s)).collect())
    }

    /// Top-level outputs and registers the signal reaches.
    fn fan_out(&self, py: Python<'_>, signal: &str) -> PyResult<Vec<String>> {
        let d = self.design.borrow(py);
        let sig = d.signal_id(signal)?;
        let design = &d.c.design;
        let sinks = self.df.fan_out(design, sig).into_iter();
        Ok(sinks.map(|s| path(design, s)).collect())
    }

    /// Inferred registers.
    fn registers(&self, py: Python<'_>) -> Vec<Register> {
        let d = self.design.borrow(py);
        let design = &d.c.design;
        let reset = |r: &Option<analysis::Reset>| {
            r.as_ref()
                .map(|r| (text(design, &r.when), text(design, &r.value)))
        };
        self.df
            .registers
            .iter()
            .map(|r| {
                let drv = &self.df.drivers[r.driver];
                Register {
                    signal: analysis::signal_name(design, drv.signal, drv.lsb, drv.width),
                    clock: r.clock.as_ref().map(|c| text(design, &c.value)),
                    edge: r.clock.as_ref().map(|c| edge(c.edge)),
                    async_reset: reset(&r.async_reset),
                    sync_reset: reset(&r.sync_reset),
                    enables: texts(design, &r.enables),
                    next: text(design, &r.next),
                    location: location(&d.c.db, drv.span),
                }
            })
            .collect()
    }

    /// Inferred latches.
    fn latches(&self, py: Python<'_>) -> Vec<Latch> {
        let d = self.design.borrow(py);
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
    fn memories(&self, py: Python<'_>) -> Vec<Memory> {
        let d = self.design.borrow(py);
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
        let d = self.design.borrow(py);
        let design = &d.c.design;
        analysis::state_machines(design, &self.df)
            .iter()
            .map(|m| {
                let state = |v: &LogicVec| m.state_name(design, v);
                StateMachine {
                    signal: path(design, m.signal),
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
        let d = self.design.borrow(py);
        let loc = d.loc();
        analysis::to_json(&d.c.design, &self.df, &loc)
    }

    /// The dataflow as readable text.
    fn to_text(&self, py: Python<'_>) -> String {
        let d = self.design.borrow(py);
        let loc = d.loc();
        analysis::to_text(&d.c.design, &self.df, &loc)
    }

    /// The signal graph in Graphviz DOT.
    fn to_dot(&self, py: Python<'_>) -> String {
        let d = self.design.borrow(py);
        analysis::to_dot(&d.c.design, &self.df)
    }
}

/// Edits to the source files of a design that keep formatting and comments.
/// A refused edit raises `ValueError` and records nothing.
#[pyclass(module = "verilox", unsendable)]
struct Rewriter {
    design: Py<Design>,
    inner: verilox::rewrite::Rewriter,
}

fn refused(e: verilox::rewrite::RewriteError) -> PyErr {
    PyValueError::new_err(e.to_string())
}

#[pymethods]
impl Rewriter {
    #[new]
    fn new(design: Py<Design>) -> Rewriter {
        Rewriter {
            design,
            inner: verilox::rewrite::Rewriter::new(),
        }
    }

    /// Renames `old`, declared in `module`, with its references, and its
    /// connections in instances when it is a port or parameter.
    fn rename(&mut self, py: Python<'_>, module: &str, old: &str, new: &str) -> PyResult<()> {
        let d = self.design.borrow(py);
        self.inner.rename(&d.c, module, old, new).map_err(refused)
    }

    /// Adds a port in the header's style; `ty` is the data type text or "".
    fn add_port(
        &mut self,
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
        let d = self.design.borrow(py);
        self.inner
            .add_port(&d.c, module, direction, ty, name)
            .map_err(refused)
    }

    /// Removes a port, its declaration and its named connections.
    fn remove_port(&mut self, py: Python<'_>, module: &str, name: &str) -> PyResult<()> {
        let d = self.design.borrow(py);
        self.inner.remove_port(&d.c, module, name).map_err(refused)
    }

    /// Inserts module items before the end of `module`.
    fn insert(&mut self, py: Python<'_>, module: &str, text: &str) -> PyResult<()> {
        let d = self.design.borrow(py);
        self.inner.insert(&d.c, module, text).map_err(refused)
    }

    /// Applies the edits and returns `(path, text)` for every changed file.
    /// Writes nothing; the rewriter is empty afterwards.
    fn finish(&mut self, py: Python<'_>) -> PyResult<Vec<(String, String)>> {
        let d = self.design.borrow(py);
        let edits = std::mem::take(&mut self.inner);
        let files = edits.finish(&d.c).map_err(refused)?;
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
    files,
    *,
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
    files: Vec<PathBuf>,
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
    let mut sources = verilox::Sources::default();
    sources.files = files;
    sources.libraries = libraries.unwrap_or_default();
    sources.include_dirs = include_dirs.unwrap_or_default();
    sources.defines = defines
        .unwrap_or_default()
        .into_iter()
        .map(|(name, value)| Define { name, value })
        .collect();
    sources.keywords = keywords;
    sources.strict = strict;
    sources.tops = top.unwrap_or_default();
    sources.blackbox_unknown = blackbox_unknown;
    sources.expand = expand;
    let c = verilox::compile(&sources).map_err(|e| PyOSError::new_err(e.to_string()))?;
    Ok(Design {
        c,
        instances: OnceCell::new(),
        signals: RefCell::default(),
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
    m.add_class::<Driver>()?;
    m.add_class::<Register>()?;
    m.add_class::<Latch>()?;
    m.add_class::<Memory>()?;
    m.add_class::<WritePort>()?;
    m.add_class::<ReadPort>()?;
    m.add_class::<StateMachine>()?;
    m.add_class::<Transition>()?;
    m.add_class::<Rewriter>()?;
    Ok(())
}
