// SPDX-License-Identifier: Apache-2.0
//! Python bindings: compiled designs stay in Rust behind handles, queries
//! return small value objects

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

mod clocks;
mod expr;
mod netlist;
mod syntax;
mod ty;

use pyo3::exceptions::{PyKeyError, PyOSError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyDict;
use verilox::analysis::{self, Node, NodeRef, Origin, SignalBits};
use verilox::diag::Severity;
use verilox::elab::ir::Edge;
use verilox::elab::{self, Direction, InstanceId, SignalId};
use verilox::hir::internal::Table;
use verilox::rewrite::RewriteError;
use verilox::span::{SourceDb, Span};
use verilox::syntax::{Define, KeywordVersion};
use verilox::Compiled;

use clocks::{ClockDomain, Crossing, ScanChain, TestIssue};
use expr::Expr;
use syntax::Token;
use ty::{Member, Type};

/// A finding and its place in the source. `code` stays the same between
/// releases, the words of `message` may not. `notes` say more, such as the
/// macro that the place is in. `str()` gives all of it as text.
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

/// Where a name is declared, an ANSI port declaration or the top module
/// starts, or the assignment or procedural block of a driver starts. `str()`
/// of a location is `file:line:column`.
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

/// Attributes, given to Python as a dict of their values.
struct Attributes(elab::List<elab::Attribute>);

impl<'py> IntoPyObject<'py> for Attributes {
    type Target = PyDict;
    type Output = Bound<'py, PyDict>;
    type Error = PyErr;

    fn into_pyobject(self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        (&self).into_pyobject(py)
    }
}

impl<'py> IntoPyObject<'py> for &Attributes {
    type Target = PyDict;
    type Output = Bound<'py, PyDict>;
    type Error = PyErr;

    fn into_pyobject(self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        for a in &self.0 {
            d.set_item(&a.name, a.value.display())?;
        }
        Ok(d)
    }
}

/// A port of an instance. `width` counts the bits of all elements; an
/// interface port has neither `width` nor `data_type`.
#[pyclass(module = "verilox", frozen, get_all)]
struct Port {
    name: String,
    direction: &'static str,
    width: Option<u32>,
    data_type: Option<Py<Type>>,
    attributes: Attributes,
    location: Location,
}

#[pymethods]
impl Port {
    fn __repr__(&self) -> String {
        format!("<Port {} {}>", self.direction, self.name)
    }
}

/// A net or variable of an instance. `path` starts at the top, `type` is the
/// text of `data_type`, and `width` counts the bits of all elements.
#[pyclass(module = "verilox", frozen, get_all)]
struct Signal {
    name: String,
    path: String,
    kind: &'static str,
    r#type: String,
    data_type: Py<Type>,
    width: u32,
    signed: bool,
    attributes: Attributes,
    location: Location,
}

#[pymethods]
impl Signal {
    fn __repr__(&self) -> String {
        format!("<Signal {} {}>", self.path, self.r#type)
    }
}

/// What a port of an instance is connected to in the parent. `value` is
/// `None` when the port is left open. `port` is the position of the connection
/// when one to a black box does not name its port.
///
/// The value of an interface port is the path of the interface instance, with
/// the modport when one is named: `top.bus.slave`. `interfaces` has the path
/// alone, one for each element of an array of ports, and is empty for other
/// ports. `expr` is `unknown` there.
#[pyclass(module = "verilox", frozen, get_all)]
struct Connection {
    port: String,
    value: Option<String>,
    expr: Option<Py<Expr>>,
    interfaces: Vec<String>,
    modport: Option<String>,
}

#[pymethods]
impl Connection {
    fn __repr__(&self) -> String {
        let value = self.value.as_deref().unwrap_or("");
        format!("<Connection .{}({value})>", self.port)
    }
}

/// An instance of a module or interface, or a cell of unknown contents. It
/// reads its attributes from the design when asked for, and keeps the design in
/// memory. Lists are built anew on each access.
///
/// `drivers` has what the instance's own assignments and procedural blocks
/// drive; `Dataflow.drivers` also follows ports and cells.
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
                let mut value = node.as_ref().map(|n| text(&c.design, n));
                let expr = node.map(|n| Py::new(py, Expr::new(self.design.clone_ref(py), n)));
                let mut interfaces = Vec::new();
                let mut modport = None;
                if let Some(bound) = &x.interface {
                    let paths = bound.instances.iter().map(|&i| c.design[i].path.clone());
                    interfaces.extend(paths);
                    modport.clone_from(&bound.modport);
                    let through = modport.iter().map(|m| format!(".{m}")).collect::<String>();
                    let named: Vec<_> =
                        interfaces.iter().map(|i| format!("{i}{through}")).collect();
                    value = Some(named.join(", "));
                }
                Ok(Connection {
                    port: x.port.to_string(),
                    value,
                    expr: expr.transpose()?,
                    interfaces,
                    modport,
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

    /// Parameters that can be set from outside, with their values as text, in
    /// the order of the declaration.
    #[getter]
    fn parameters<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        self.params(py, false)
    }

    /// Local parameters, with their values as text, in the order of the
    /// declaration.
    #[getter]
    fn localparams<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        self.params(py, true)
    }

    /// Attributes of the instantiation, with their values as text.
    #[getter]
    fn attributes(&self) -> Attributes {
        self.read(|_, inst| Attributes(inst.attributes.clone()))
    }

    /// Attributes of the module, with their values as text.
    #[getter]
    fn module_attributes(&self) -> Attributes {
        self.read(|_, inst| Attributes(inst.module_attributes.clone()))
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
        attributes: Attributes(s.attributes.clone()),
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
        attributes: Attributes(p.attributes.clone()),
        location: location(db, p.span),
    })
}

/// A design that `compile` has read and elaborated. Paths start at a top,
/// such as `top.u_fifo.count`.
#[pyclass(module = "verilox", frozen)]
struct Design {
    c: Compiled,
    /// Instances sorted by path, then in creation order.
    instances: OnceLock<Vec<InstanceId>>,
    /// Signal indices sorted by name, of the instances signals were looked
    /// up in.
    signals: Mutex<HashMap<InstanceId, Vec<usize>>>,
    syntax: OnceLock<Vec<Table>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Design {
    fn syntax_tables(&self) -> &[Table] {
        self.syntax.get_or_init(|| self.c.syntax_tables())
    }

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
    /// What reading and elaborating the design found. `Dataflow.diagnostics`
    /// has what the analysis of its logic finds.
    #[getter]
    fn diagnostics(&self) -> Vec<Diagnostic> {
        self.c
            .diagnostics
            .iter()
            .map(|d| diagnostic(&self.c.db, d))
            .collect()
    }

    /// Whether one of `diagnostics` is an error.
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

    /// The instance at a path, or `None` when there is none.
    fn instance(slf: &Bound<'_, Self>, path: &str) -> Option<Instance> {
        Some(Instance {
            id: slf.get().instance_id(path)?,
            design: slf.clone().unbind(),
        })
    }

    /// The signal at a path, such as `top.u0.y`. Raises `KeyError` when there
    /// is none.
    fn signal(&self, py: Python<'_>, path: &str) -> PyResult<Signal> {
        let id = self.signal_id(path)?;
        let inst = &self.c.design[id.instance()];
        inst.signals
            .get(id.index())
            .map(|s| signal(py, &self.c.db, inst, s))
            .ok_or_else(|| PyKeyError::new_err(path.to_string()))?
    }

    /// The syntax tree of each source and library file, in the order they were
    /// read: its root, of the kind `SourceFile`. An included file is part of the
    /// tree of the file that includes it.
    fn syntax(slf: &Bound<'_, Self>) -> Vec<syntax::Node> {
        let design = slf.get();
        slf.py().detach(|| _ = design.syntax_tables());
        syntax::roots(slf)
    }

    /// The elaborated design as JSON.
    fn to_json(&self, py: Python<'_>) -> String {
        py.detach(|| elab::to_json(&self.c.design))
    }

    /// The elaborated design as text to read.
    fn to_text(&self, py: Python<'_>) -> String {
        py.detach(|| elab::to_text(&self.c.design))
    }

    /// The sources without the libraries as normalized Verilog: macros
    /// expanded, comments left out, one statement per line.
    fn emit(&self, py: Python<'_>) -> String {
        py.detach(|| {
            let library = self.c.library();
            let units = library.units.iter().filter(|u| !u.library);
            units.map(|u| verilox::codegen::emit(&u.root)).collect()
        })
    }

    /// The elaborated design in Verilog: one module per set of parameter
    /// values, with generate blocks flattened.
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
    /// With `src`, every module, signal, cell and process has its place in the
    /// source as attribute `src`, which Yosys shows in its messages.
    #[pyo3(signature = (*, src=false))]
    fn emit_rtlil(&self, py: Python<'_>, src: bool) -> Rtlil {
        let c = &self.c;
        let out = py.detach(|| match src {
            true => verilox::codegen::emit_rtlil_with_sources(&c.design, &c.db),
            false => verilox::codegen::emit_rtlil(&c.design),
        });
        let diagnostics = out.diagnostics.iter();
        Rtlil {
            diagnostics: diagnostics.map(|d| diagnostic(&self.c.db, d)).collect(),
            text: out.text,
        }
    }

    /// Analyzes what drives each signal. Raises `ValueError` when the design
    /// was compiled with `expand=False`.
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

    /// The design as modules of nets and instances, to edit and to write as
    /// Verilog. It is a copy: changes to it do not reach the design. Raises
    /// `ValueError` when the design has errors.
    fn netlist(slf: &Bound<'_, Self>) -> PyResult<netlist::Netlist> {
        netlist::Netlist::of(slf)
    }

    fn __repr__(&self) -> String {
        format!("<Design tops={:?}>", self.tops())
    }
}

/// A design in RTLIL. A construct without an RTLIL form is written as x and
/// has an `E-RTLIL-UNSUPPORTED` in `diagnostics`: check them before using
/// `text`.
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

/// An elaborated design in Verilog. What the output cannot represent has an
/// `E-EMIT-UNSUPPORTED` in `diagnostics`: check them before using `text`.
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

/// What drives the `width` bits from `lsb` up of the signal at `path`;
/// `signal` is that bit range as text. `reads` has the paths of the signals
/// in `value`, and `expr` is `value` as a tree.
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
    location: Location,
    design: Py<Design>,
    node: NodeRef,
}

fn driver(py: Python<'_>, owner: &Py<Design>, d: &analysis::Driver) -> Driver {
    let c = &owner.get().c;
    let design = &c.design;
    Driver {
        signal: analysis::signal_name(design, d.signal, d.lsb, d.width),
        path: path(design, d.signal),
        lsb: d.lsb,
        width: d.width,
        kind: d.kind.as_str(),
        origin: match d.origin {
            Origin::Process { .. } => "process",
            Origin::PortIn { .. } | Origin::PortOut { .. } | Origin::Joined { .. } => "connection",
            Origin::Cell { .. } => "cell",
            Origin::MemoryWrite => "memory",
            Origin::External => "input",
            _ => "other",
        },
        location: location(&c.db, d.span),
        design: owner.clone_ref(py),
        node: d.value.clone(),
    }
}

#[pymethods]
impl Driver {
    /// What it drives, as text.
    #[getter]
    fn value(&self) -> String {
        text(&self.design.get().c.design, &self.node)
    }

    /// Paths of the signals in `value`.
    #[getter]
    fn reads(&self) -> Vec<String> {
        let design = &self.design.get().c.design;
        let signals = self.node.signals().into_iter();
        signals.map(|s| path(design, s)).collect()
    }

    /// `value` as an expression.
    #[getter]
    fn expr(&self, py: Python<'_>) -> Expr {
        Expr::new(self.design.clone_ref(py), self.node.clone())
    }

    fn __repr__(&self) -> String {
        format!("<Driver {} <- {}>", self.signal, self.value())
    }
}

/// A register that holds the `width` bits from `lsb` up of the signal at
/// `path`; `signal` is that bit range as text.
///
/// `clock_expr`, `enable_exprs` and `next_expr` are `clock`, `enables` and
/// `next` as trees. Resets are a condition and the value loaded;
/// `other_resets` are further asynchronous ones, such as a set.
///
/// `nets` hold the value where the design uses it: `signal` itself or, when
/// its module only stores what its parent gives it, such as a flip-flop of a
/// library, the nets of the parent, lowest bits first.
#[pyclass(module = "verilox", frozen)]
struct Register {
    #[pyo3(get)]
    signal: String,
    #[pyo3(get)]
    path: String,
    #[pyo3(get)]
    lsb: u32,
    #[pyo3(get)]
    width: u32,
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

    fn text(&self, node: &Node) -> String {
        text(&self.df.get().design.get().c.design, node)
    }

    fn reset(&self, r: &analysis::Reset) -> (String, String) {
        (self.text(&r.when), self.text(&r.value))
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

    /// Its clock.
    #[getter]
    fn clock(&self) -> Option<String> {
        let clock = self.inferred().clock.as_ref();
        clock.map(|c| self.text(&c.value))
    }

    /// The clock edge that loads it.
    #[getter]
    fn edge(&self) -> Option<&'static str> {
        self.inferred().clock.as_ref().map(|c| edge(c.edge))
    }

    /// Condition and value of its asynchronous reset.
    #[getter]
    fn async_reset(&self) -> Option<(String, String)> {
        let reset = self.inferred().async_reset.as_ref();
        reset.map(|r| self.reset(r))
    }

    /// Further asynchronous resets, such as a set.
    #[getter]
    fn other_resets(&self) -> Vec<(String, String)> {
        let resets = self.inferred().other_resets.iter();
        resets.map(|r| self.reset(r)).collect()
    }

    /// Condition and value of its synchronous reset.
    #[getter]
    fn sync_reset(&self) -> Option<(String, String)> {
        let reset = self.inferred().sync_reset.as_ref();
        reset.map(|r| self.reset(r))
    }

    /// Conditions under which it loads.
    #[getter]
    fn enables(&self) -> Vec<String> {
        let enables = self.inferred().enables.iter();
        enables.map(|e| self.text(e)).collect()
    }

    /// The value it loads.
    #[getter]
    fn next(&self) -> String {
        self.text(&self.inferred().next)
    }

    /// Where it is assigned.
    #[getter]
    fn location(&self) -> Location {
        let Dataflow { df, design, .. } = self.df.get();
        let driver = &df.drivers[self.inferred().driver];
        location(&design.get().c.db, driver.span)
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

/// A latch that holds the `width` bits from `lsb` up of the signal at `path`;
/// `signal` is that bit range as text. `intended` when it comes from an
/// `always_latch`.
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct Latch {
    signal: String,
    path: String,
    lsb: u32,
    width: u32,
    intended: bool,
    location: Location,
}

#[pymethods]
impl Latch {
    fn __repr__(&self) -> String {
        format!("<Latch {}>", self.signal)
    }
}

/// Writes the `width` bits from `lsb` up of the word at `address` while every
/// condition in `enables` holds. `element` names the bits written, also in an
/// array of several dimensions, as in `top.m[1][top.i]`.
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
    element: String,
}

#[pymethods]
impl WritePort {
    fn __repr__(&self) -> String {
        format!("<WritePort [{}] <- {}>", self.address, self.data)
    }
}

/// Reads the word at `address` for the signal `target`, on a clock edge when
/// `synchronous`. `element` names the bits read.
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct ReadPort {
    address: String,
    target: String,
    synchronous: bool,
    element: String,
}

#[pymethods]
impl ReadPort {
    fn __repr__(&self) -> String {
        format!("<ReadPort {} <- [{}]>", self.target, self.address)
    }
}

/// An unpacked array that clocked logic writes at a run-time index, and the
/// ports that write and read it.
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

/// A change from the state `source` to the state `target`, which happens
/// while every condition in `when` holds. A state that stays the same has no
/// transition.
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

/// A register that moves between constant states. `signal` holds the state:
/// the register or, when its module only stores what its parent gives it, a net
/// of the parent. `reset` is `None` when no reset sets the state.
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

/// What drives each signal of a design, and what follows from it.
///
/// A signal is given by its path, or bits of it as `signal` attributes name
/// them, such as `top.q[3:0]`, `top.table[2]` or `top.r.state`. A name that is
/// not in the design raises `KeyError`.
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
    /// Lint of the logic: multiple drivers, latches, combinational loops,
    /// races, undriven and unused signals, and what could not be followed.
    #[getter]
    fn diagnostics(&self) -> Vec<Diagnostic> {
        let d = self.design.get();
        self.df
            .diagnostics
            .iter()
            .map(|x| diagnostic(&d.c.db, x))
            .collect()
    }

    /// What drives a signal, one driver for each range of bits that is driven
    /// apart.
    fn drivers(&self, py: Python<'_>, signal: &str) -> PyResult<Vec<Driver>> {
        let bits = self.design.get().bits(signal)?;
        let drivers = self.df.drivers_of_bits(bits);
        Ok(drivers.map(|x| driver(py, &self.design, x)).collect())
    }

    /// Drivers whose value reads a signal.
    fn readers(&self, py: Python<'_>, signal: &str) -> PyResult<Vec<Driver>> {
        let bits = self.design.get().bits(signal)?;
        let readers = self.df.readers_of_bits(bits);
        Ok(readers.map(|x| driver(py, &self.design, x)).collect())
    }

    /// What a signal depends on through combinational logic: top-level inputs,
    /// registers, memories and undriven signals. The logic is followed bit by
    /// bit, and also ends at the signals in `stop`. The result has the paths of
    /// signals, or with `bits=True` their bits.
    #[pyo3(signature = (signal, *, bits = false, stop = None))]
    fn fan_in(
        &self,
        py: Python<'_>,
        signal: &str,
        bits: bool,
        stop: Option<Vec<String>>,
    ) -> PyResult<Vec<String>> {
        let d = self.design.get();
        let (to, stop) = (d.bits(signal)?, signals(d, stop)?);
        Ok(py.detach(|| d.names(&self.df.fan_in_bits(to, &stop).bits, bits)))
    }

    /// The top-level outputs, registers and memories that a signal reaches
    /// through combinational logic. A clock reaches the registers it loads.
    /// `bits` and `stop` are those of `fan_in`.
    #[pyo3(signature = (signal, *, bits = false, stop = None))]
    fn fan_out(
        &self,
        py: Python<'_>,
        signal: &str,
        bits: bool,
        stop: Option<Vec<String>>,
    ) -> PyResult<Vec<String>> {
        let d = self.design.get();
        let (from, stop) = (d.bits(signal)?, signals(d, stop)?);
        Ok(py.detach(|| {
            let reached = self.df.fan_out_bits(&d.c.design, from, &stop);
            d.names(&reached, bits)
        }))
    }

    /// The drivers by which a value gets from `source` to `target`, the one
    /// that reads `source` first: a path with the fewest drivers, or `None`. It
    /// crosses registers and memories only with `registers=True`, but can end
    /// at one without.
    #[pyo3(signature = (source, target, *, registers = false))]
    fn path(
        &self,
        py: Python<'_>,
        source: &str,
        target: &str,
        registers: bool,
    ) -> PyResult<Option<Vec<Driver>>> {
        let d = self.design.get();
        let (from, to) = (d.bits(source)?, d.bits(target)?);
        let steps = py.detach(|| self.df.path(from, to, registers));
        let step = |s: &analysis::PathStep| driver(py, &self.design, &self.df.drivers[s.driver]);
        Ok(steps.map(|s| s.iter().map(step).collect()))
    }

    /// The dataflow while signals or bits have fixed values, such as
    /// `{"top.test_mode": 1}`: what follows from them is constant too, and
    /// branches that cannot be taken are gone. Its `diagnostics` stay those of
    /// the design. Raises `ValueError` when a value does not fit its bits.
    fn with_constants(&self, py: Python<'_>, constants: &Bound<'_, PyDict>) -> PyResult<Dataflow> {
        let given = clocks::constants(self.design.get(), constants)?;
        Ok(Dataflow {
            design: self.design.clone_ref(py),
            df: py.detach(|| self.df.with_constants(&given)),
        })
    }

    /// The registers and memories that each clock loads. The clocks of each
    /// group in `same` count as one, such as `[["top.clk", "top.clk_on"]]` for
    /// two inputs that the same clock drives. A bit that is named is a clock,
    /// also alone in its group, when a gate has several inputs that could be
    /// one.
    #[pyo3(signature = (*, same = Vec::new()))]
    fn clock_domains(&self, py: Python<'_>, same: Vec<Vec<String>>) -> PyResult<Vec<ClockDomain>> {
        let same = clocks::groups(self.design.get(), &same)?;
        let design = &self.design.get().c.design;
        Ok(py.detach(|| clocks::domains(design, &self.df, &same)))
    }

    /// What gets from the registers of one clock domain to those of another,
    /// and how it is protected. `same` is that of `clock_domains`. Left out is
    /// what comes from top-level inputs, latches and black boxes, whose clock is
    /// not known.
    #[pyo3(signature = (*, same = Vec::new()))]
    fn clock_crossings(&self, py: Python<'_>, same: Vec<Vec<String>>) -> PyResult<Vec<Crossing>> {
        let same = clocks::groups(self.design.get(), &same)?;
        let design = &self.design.get().c.design;
        Ok(py.detach(|| clocks::crossings(design, &self.df, &same)))
    }

    /// Registers whose clock or reset a scan test cannot control. Ask with the
    /// test mode and scan enable inputs held active by `with_constants`.
    fn test_issues(&self, py: Python<'_>) -> Vec<TestIssue> {
        let design = &self.design.get().c.design;
        py.detach(|| clocks::test_issues(design, &self.df))
    }

    /// The registers through which a value gets to a scan output. Ask with the
    /// scan enable input held active by `with_constants`.
    fn scan_chain(&self, py: Python<'_>, output: &str) -> PyResult<ScanChain> {
        let d = self.design.get();
        let output = d.bits(output)?;
        Ok(py.detach(|| clocks::scan_chain(&d.c.design, &self.df, output)))
    }

    /// The registers, with their clocks, resets and enables.
    fn registers(slf: &Bound<'_, Self>) -> Vec<Register> {
        let Dataflow { df, design } = slf.get();
        let design = &design.get().c.design;
        let registers = df.registers.iter().enumerate();
        registers
            .map(|(index, r)| {
                let drv = &df.drivers[r.driver];
                Register {
                    signal: analysis::signal_name(design, drv.signal, drv.lsb, drv.width),
                    path: path(design, drv.signal),
                    lsb: drv.lsb,
                    width: drv.width,
                    df: slf.clone().unbind(),
                    index,
                }
            })
            .collect()
    }

    /// The latches, intended or not.
    fn latches(&self, py: Python<'_>) -> Vec<Latch> {
        let c = &self.design.get().c;
        let latch = |l: &analysis::Latch| {
            let drv = &self.df.drivers[l.driver];
            Latch {
                signal: analysis::signal_name(&c.design, drv.signal, drv.lsb, drv.width),
                path: path(&c.design, drv.signal),
                lsb: drv.lsb,
                width: drv.width,
                intended: l.intended,
                location: location(&c.db, drv.span),
            }
        };
        py.detach(|| self.df.latches.iter().map(latch).collect())
    }

    /// The memories, with their ports.
    fn memories(&self, py: Python<'_>) -> Vec<Memory> {
        let design = &self.design.get().c.design;
        let write = |w: &analysis::WritePort| WritePort {
            clock: w.clock.as_ref().map(|c| text(design, &c.value)),
            edge: w.clock.as_ref().map(|c| edge(c.edge)),
            enables: texts(design, &w.enables),
            address: text(design, &w.address),
            lsb: w.lsb,
            width: w.width,
            data: text(design, &w.data),
            element: text(design, &w.element),
        };
        let read = |r: &analysis::ReadPort| ReadPort {
            address: text(design, &r.address),
            target: path(design, r.target),
            synchronous: r.synchronous,
            element: text(design, &r.element),
        };
        let memory = |m: &analysis::Memory| Memory {
            signal: path(design, m.signal),
            writes: m.writes.iter().map(write).collect(),
            reads: m.reads.iter().map(read).collect(),
        };
        py.detach(|| self.df.memories.iter().map(memory).collect())
    }

    /// The state machines among the registers.
    fn state_machines(&self, py: Python<'_>) -> Vec<StateMachine> {
        let design = &self.design.get().c.design;
        let machines = py.detach(|| analysis::state_machines(design, &self.df));
        machines
            .iter()
            .map(|m| {
                let state = m.state_names(design);
                StateMachine {
                    signal: analysis::signal_name(design, m.signal, m.lsb, m.width),
                    states: m.states.iter().map(&state).collect(),
                    reset: m.reset.as_ref().map(&state),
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

    /// The dataflow as text to read.
    fn to_text(&self, py: Python<'_>) -> String {
        let d = self.design.get();
        py.detach(|| analysis::to_text(&d.c.design, &self.df, &d.loc()))
    }

    /// The graph of all signals in Graphviz DOT.
    fn to_dot(&self, py: Python<'_>) -> String {
        let design = &self.design.get().c.design;
        py.detach(|| analysis::to_dot(design, &self.df))
    }
}

/// Edits to the source files of a design that keep formatting and comments.
/// Every edit is checked against the design as it was compiled. One that is
/// refused raises `ValueError` and records nothing.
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

    /// Renames `old`, which `module` declares, and every reference to it. For a
    /// port or parameter that includes the connections of instances.
    fn rename(&self, py: Python<'_>, module: &str, old: &str, new: &str) -> PyResult<()> {
        self.edit(py, |r, c| r.rename(c, module, old, new))
    }

    /// Adds a port in the style of the header. `ty` is the text of its data
    /// type, such as `logic [7:0]`, or empty. Instances are not changed.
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

    /// Removes a port with its declaration and its connections by name. Uses in
    /// the module stay.
    fn remove_port(&self, py: Python<'_>, module: &str, name: &str) -> PyResult<()> {
        self.edit(py, |r, c| r.remove_port(c, module, name))
    }

    /// Adds declarations, assignments, instances or other items before the end
    /// of `module`.
    fn insert(&self, py: Python<'_>, module: &str, text: &str) -> PyResult<()> {
        self.edit(py, |r, c| r.insert(c, module, text))
    }

    /// Puts `text` in place of a node of `Design.syntax()`: an expression, a
    /// statement, a data type, an item of a module, interface, package or
    /// generate block, or a declaration in a block, function or task. The text is
    /// one of the same sort; several items or declarations can take the place of
    /// one, and an empty text removes it. An expression gets parentheses where the operators around it need them. Comments in the node
    /// go with it. Names in the text are not checked: compile the result.
    fn replace(&self, py: Python<'_>, node: &syntax::Node, text: &str) -> PyResult<()> {
        if !syntax::is_of(node, &self.design) {
            return Err(PyValueError::new_err("the node is of another design"));
        }
        let place = syntax::place(node);
        self.edit(py, |r, c| r.replace_at(c, place, text))
    }

    /// The path and the new text of every changed file. Writes nothing, and
    /// leaves the rewriter without edits. When a file is not UTF-8, two edits
    /// change the same text or a replacement breaks the syntax it raises
    /// `ValueError` and keeps them.
    fn finish(&self, py: Python<'_>) -> PyResult<Vec<(OsString, String)>> {
        let files = self.edit(py, |r, c| {
            let files = r.clone().finish(c)?;
            *r = verilox::rewrite::Rewriter::new();
            Ok(files)
        })?;
        let db = &self.design.get().c.db;
        // Windows resolves the path of a file to `\\?\C:\...`.
        let name = |p: PathBuf| match p.to_string_lossy().starts_with(r"\\?\") {
            true => db.display_path(&p).into(),
            false => p.into_os_string(),
        };
        Ok(files.into_iter().map(|(p, t)| (name(p), t)).collect())
    }
}

/// The text of a parameter value: an expression, or a number, which gets a
/// size when 32 bits do not hold it.
fn parameter_value(value: &Bound<'_, PyAny>) -> PyResult<String> {
    if let Ok(text) = value.extract() {
        return Ok(text);
    }
    let wrong = |_| PyTypeError::new_err("the value of a parameter is a str or an int");
    let number = value.call_method0("__index__").map_err(wrong)?;
    let bits: usize = number.call_method0("bit_length")?.extract()?;
    let text = number.str()?.to_string();
    if bits < 32 {
        return Ok(text);
    }
    let (sign, digits) = match text.strip_prefix('-') {
        Some(digits) => ("-", digits),
        None => ("", text.as_str()),
    };
    Ok(format!("{sign}{}'sd{digits}", bits + 1))
}

/// The error of Python for `e`, with `errno`, `filename` and the class for it.
fn unreadable(py: Python<'_>, e: verilox::CompileError) -> PyErr {
    match &e {
        verilox::CompileError::Read { path, source, .. } => os_error(py, path, source),
        _ => PyOSError::new_err(e.to_string()),
    }
}

fn os_error(py: Python<'_>, path: &Path, source: &std::io::Error) -> PyErr {
    let Some(code) = source.raw_os_error() else {
        return PyOSError::new_err(format!("{}: {source}", path.display()));
    };
    let text = source.to_string();
    let text = text
        .strip_suffix(&format!(" (os error {code})"))
        .unwrap_or(&text);
    // Windows takes the last argument for the code, other systems the first.
    let arguments = (code, text, path.as_os_str(), code);
    let error = py.get_type::<PyOSError>().call1(arguments);
    error.map_or_else(|e| e, PyErr::from_value)
}

fn list_of_paths(value: &Bound<'_, PyAny>) -> PyResult<Option<Vec<PathBuf>>> {
    if value.is_none() {
        return Ok(None);
    }
    if value.is_instance_of::<pyo3::types::PyString>() {
        return Err(PyTypeError::new_err(
            "expected a list of paths, for example [\"top.sv\"]",
        ));
    }
    value.extract()
}

fn list_of_strings(value: &Bound<'_, PyAny>) -> PyResult<Option<Vec<String>>> {
    if value.is_none() {
        return Ok(None);
    }
    if value.is_instance_of::<pyo3::types::PyString>() {
        return Err(PyTypeError::new_err(
            "expected a list of strings, for example [\"top\"]",
        ));
    }
    value.extract()
}

/// Reads, elaborates and checks a design. What is wrong with the design is in
/// `diagnostics` of the result. Raises `OSError`, such as `FileNotFoundError`,
/// when a file cannot be read and `ValueError` for an unknown keyword set.
///
/// `files`, then `texts`, then `libraries` are read in order, and a macro
/// defined in one is defined in those after it. Modules and packages can come
/// in any order.
///
/// `texts` has source text that is not in a file, by the name that diagnostics
/// give it. A text with the path of a file as its name is read in place of that
/// file where another argument, a source or a library folder leads to it, and
/// as a source when nothing does. The last of several texts for a file counts.
///
/// `file_lists` are lists as other tools read them with `-f`. What they name
/// comes before the other arguments, so `defines` can replace a macro of a list.
/// Paths in a list are relative to its folder. It may hold `+incdir+DIR`,
/// `+define+NAME=VALUE`, `+libext+ENDING`, `-I DIR`, `-D NAME=VALUE`,
/// `-v LIBRARY`, `-y DIR`, `--top NAME`, `-G NAME=VALUE`, `-f LIST` and
/// environment variables; other options are ignored.
///
/// `top` names the top modules, instead of those that a list names. The default
/// is every module of `files` and `texts` that no other module instantiates.
///
/// `libraries` are files whose modules resolve instances and are never tops.
/// A module, interface or package that no file defines is read from the file
/// of its name in the first of `library_dirs` that has one, with an ending of
/// `library_extensions`, by default `.v` or `.sv`.
///
/// `parameters` sets parameters: a plain name is one of the top modules, a
/// path such as `u_core.g[1].DEPTH` one of an instance below them. A value is
/// a number or the text of a constant expression, so a string has quotes in
/// it: `{"WIDTH": 16, "MODE": '"fast"'}`.
///
/// A file is included from the folder of the file that includes it or from
/// `include_dirs`. `defines` has macros with their text, `None` for no text.
///
/// `keywords` is the version of the reserved words: `1364-1995`, `1364-2001`,
/// `1364-2001-noconfig`, `1364-2005`, `1800-2005`, `1800-2009`, `1800-2012`,
/// `1800-2017` or `1800-2023`. With `strict=True` verification constructs, which
/// are otherwise skipped with a warning, are errors. With `blackbox_unknown=True`
/// an instance of an undefined module is a cell of unknown contents instead of an
/// error.
///
/// With `expand=False` the design holds each module once for each set of
/// parameter values, however many instances it has. `instances()` gives
/// these modules, which have no parent, each followed by the instances
/// inside it. `module` is the path of the module an instance refers to,
/// which has its children and drivers. Dataflow needs an expanded design.
#[pyfunction]
#[pyo3(signature = (
    files = None,
    *,
    texts = None,
    file_lists = None,
    top = None,
    libraries = None,
    library_dirs = None,
    library_extensions = None,
    include_dirs = None,
    defines = None,
    parameters = None,
    keywords = "1800-2023",
    strict = false,
    blackbox_unknown = false,
    expand = true
))]
#[allow(clippy::too_many_arguments)] // keyword arguments of the Python function
fn compile(
    py: Python<'_>,
    #[pyo3(from_py_with = list_of_paths)] files: Option<Vec<PathBuf>>,
    texts: Option<Bound<'_, PyDict>>,
    #[pyo3(from_py_with = list_of_paths)] file_lists: Option<Vec<PathBuf>>,
    #[pyo3(from_py_with = list_of_strings)] top: Option<Vec<String>>,
    #[pyo3(from_py_with = list_of_paths)] libraries: Option<Vec<PathBuf>>,
    #[pyo3(from_py_with = list_of_paths)] library_dirs: Option<Vec<PathBuf>>,
    #[pyo3(from_py_with = list_of_strings)] library_extensions: Option<Vec<String>>,
    #[pyo3(from_py_with = list_of_paths)] include_dirs: Option<Vec<PathBuf>>,
    defines: Option<BTreeMap<String, Option<String>>>,
    parameters: Option<Bound<'_, PyDict>>,
    keywords: &str,
    strict: bool,
    blackbox_unknown: bool,
    expand: bool,
) -> PyResult<Design> {
    let keywords = KeywordVersion::from_spec(keywords).ok_or_else(|| {
        let known = "1364-1995, 1364-2001, 1364-2001-noconfig, 1364-2005, 1800-2005, \
                     1800-2009, 1800-2012, 1800-2017 and 1800-2023";
        PyValueError::new_err(format!(
            "unknown keyword set '{keywords}', known are {known}"
        ))
    })?;
    let unreadable = |e| unreadable(py, e);
    let mut sources = verilox::Sources::default();
    for list in file_lists.unwrap_or_default() {
        sources.read_file_list(&list).map_err(unreadable)?;
    }
    let defines = defines.unwrap_or_default().into_iter();
    let defines = defines.map(|(name, value)| Define { name, value });
    sources.defines.extend(defines);
    let dirs = include_dirs.unwrap_or_default();
    sources.include_dirs.extend(dirs);
    sources.files.extend(files.unwrap_or_default());
    if let Some(texts) = texts {
        sources.texts = texts.items().extract()?;
    }
    for (name, value) in parameters.iter().flatten() {
        let value = parameter_value(&value)?;
        sources.parameters.push((name.extract()?, value));
    }
    sources.libraries.extend(libraries.unwrap_or_default());
    let dirs = library_dirs.unwrap_or_default();
    sources.library_dirs.extend(dirs);
    let extensions = library_extensions.unwrap_or_default();
    sources.library_extensions.extend(extensions);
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
        syntax: OnceLock::new(),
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
    m.add_class::<syntax::Node>()?;
    m.add_class::<Token>()?;
    m.add_class::<Rewriter>()?;
    m.add_class::<netlist::Netlist>()?;
    m.add_class::<netlist::NetlistModule>()?;
    m.add_class::<netlist::NetlistInstance>()?;
    m.add_class::<netlist::NetlistPin>()?;
    m.add_class::<netlist::NetlistPort>()?;
    m.add_class::<netlist::NetlistNet>()?;
    m.add_class::<netlist::NetlistBit>()?;
    m.add_class::<netlist::Endpoint>()?;
    Ok(())
}
