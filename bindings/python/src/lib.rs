// SPDX-License-Identifier: Apache-2.0
//! Python bindings: compiled designs stay in Rust behind handles, queries
//! return small value objects

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use pyo3::exceptions::{PyKeyError, PyOSError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyDict;
use verilox::analysis::{self, Node, Origin};
use verilox::diag::Severity;
use verilox::elab::ir::Edge;
use verilox::elab::{self, Direction, SignalId};
use verilox::span::{SourceDb, Span};
use verilox::syntax::{Define, KeywordVersion};
use verilox::value::LogicVec;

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
}

#[pymethods]
impl Signal {
    fn __repr__(&self) -> String {
        format!("<Signal {} {}>", self.path, self.r#type)
    }
}

/// One instance of the elaborated hierarchy.
#[pyclass(module = "verilox", frozen)]
#[derive(Clone)]
struct Instance {
    #[pyo3(get)]
    path: String,
    #[pyo3(get)]
    name: String,
    #[pyo3(get)]
    definition: String,
    #[pyo3(get)]
    kind: &'static str,
    #[pyo3(get)]
    parent: Option<String>,
    #[pyo3(get)]
    children: Vec<String>,
    #[pyo3(get)]
    ports: Vec<Port>,
    #[pyo3(get)]
    signals: Vec<Signal>,
    params: Vec<(String, String, bool)>,
}

#[pymethods]
impl Instance {
    /// Parameters overridable from outside, in declaration order.
    #[getter]
    fn parameters<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        for (name, value, _) in self.params.iter().filter(|p| !p.2) {
            d.set_item(name, value)?;
        }
        Ok(d)
    }

    /// Local parameters, in declaration order.
    #[getter]
    fn localparams<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        for (name, value, _) in self.params.iter().filter(|p| p.2) {
            d.set_item(name, value)?;
        }
        Ok(d)
    }

    fn __repr__(&self) -> String {
        format!("<Instance {} ({})>", self.path, self.definition)
    }
}

fn total_width(t: &elab::Ty) -> u32 {
    t.unpacked_sizes()
        .iter()
        .fold(t.width(), |w, &n| w.saturating_mul(n))
}

fn signal(inst: &elab::Instance, s: &elab::Signal) -> Signal {
    Signal {
        name: s.name.clone(),
        path: format!("{}.{}", inst.path, s.name),
        kind: s.kind.as_str(),
        r#type: s.ty.display(),
        width: total_width(&s.ty),
        signed: s.ty.signed,
    }
}

fn instance(design: &elab::Design, id: elab::InstanceId) -> Instance {
    let inst = &design[id];
    Instance {
        path: inst.path.clone(),
        name: inst.name.clone(),
        definition: inst.definition.clone(),
        kind: inst.kind.as_str(),
        parent: inst.parent.map(|p| design[p].path.clone()),
        children: inst
            .children
            .iter()
            .map(|c| design[*c].path.clone())
            .collect(),
        ports: inst
            .ports
            .iter()
            .map(|p| Port {
                name: p.name.clone(),
                direction: match p.direction {
                    Direction::In => "input",
                    Direction::Out => "output",
                    Direction::InOut => "inout",
                    Direction::Ref => "ref",
                    Direction::Interface => "interface",
                },
                width: p.ty.as_ref().map(total_width),
            })
            .collect(),
        signals: inst.signals.iter().map(|s| signal(inst, s)).collect(),
        params: inst
            .params
            .iter()
            .map(|p| (p.name.clone(), p.value.display(), p.local))
            .collect(),
    }
}

/// A preprocessed, parsed and elaborated design. Use it, and the dataflow
/// made from it, on the thread that compiled it.
#[pyclass(module = "verilox", unsendable)]
struct Design {
    c: verilox::Compiled,
    by_path: OnceCell<HashMap<String, SignalId>>,
}

impl Design {
    fn signal_id(&self, path: &str) -> PyResult<SignalId> {
        let index = self.by_path.get_or_init(|| {
            let d = &self.c.design;
            let mut m = HashMap::new();
            for (id, inst) in d.instances() {
                for (index, s) in inst.signals.iter().enumerate() {
                    m.insert(
                        format!("{}.{}", inst.path, s.name),
                        SignalId::new(id, index),
                    );
                }
            }
            m
        });
        index
            .get(path)
            .copied()
            .or_else(|| self.c.design.find_signal(path))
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

    /// Every instance, parents before children.
    fn instances(&self) -> Vec<Instance> {
        let d = &self.c.design;
        d.preorder().into_iter().map(|id| instance(d, id)).collect()
    }

    /// The instance at a hierarchical path, or `None`.
    fn instance(&self, path: &str) -> Option<Instance> {
        let d = &self.c.design;
        d.find(path).map(|id| instance(d, id))
    }

    /// The signal at a hierarchical path, such as `top.u0.y`.
    fn signal(&self, path: &str) -> PyResult<Signal> {
        let id = self.signal_id(path)?;
        let inst = &self.c.design[id.instance()];
        inst.signals
            .get(id.index())
            .map(|s| signal(inst, s))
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

    /// Verilog: the sources normalized, or with `elaborated=True` one
    /// module per parameter set with generate blocks flattened.
    #[pyo3(signature = (elaborated = false))]
    fn emit(&self, elaborated: bool) -> String {
        if elaborated {
            return verilox::codegen::emit_elaborated(&self.c.design, &self.c.library);
        }
        self.c
            .library
            .units
            .iter()
            .filter(|u| !u.library)
            .map(|u| verilox::codegen::emit(&u.root))
            .collect()
    }

    /// Runs the dataflow analysis.
    fn dataflow(slf: &Bound<'_, Self>) -> Dataflow {
        let df = slf.borrow().c.dataflow();
        Dataflow {
            design: slf.clone().unbind(),
            df,
        }
    }

    fn __repr__(&self) -> String {
        format!("<Design tops={:?}>", self.tops())
    }
}

/// A driver of a bit range of a signal.
#[pyclass(module = "verilox", frozen, get_all)]
#[derive(Clone)]
struct Driver {
    signal: String,
    kind: &'static str,
    origin: &'static str,
    value: String,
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
}

#[pymethods]
impl Register {
    fn __repr__(&self) -> String {
        format!("<Register {}>", self.signal)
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
        let design = &d.c.design;
        Ok(self
            .df
            .drivers_of(sig)
            .map(|x| Driver {
                signal: analysis::signal_name(design, x.signal, x.lsb, x.width),
                kind: x.kind.as_str(),
                origin: match x.origin {
                    Origin::Process { .. } => "process",
                    Origin::PortIn { .. } | Origin::PortOut { .. } => "connection",
                    Origin::Cell { .. } => "cell",
                    Origin::MemoryWrite => "memory",
                    Origin::External => "input",
                    _ => "other",
                },
                value: text(design, &x.value),
            })
            .collect())
    }

    /// Inputs, register outputs and undriven signals the signal depends on
    /// through combinational logic.
    fn fan_in(&self, py: Python<'_>, signal: &str) -> PyResult<Vec<String>> {
        let d = self.design.borrow(py);
        let sig = d.signal_id(signal)?;
        let (sources, _) = self.df.fan_in(sig);
        let design = &d.c.design;
        Ok(sources
            .into_iter()
            .map(|s| analysis::signal_name(design, s, 0, u32::MAX))
            .collect())
    }

    /// Top-level outputs and registers the signal reaches.
    fn fan_out(&self, py: Python<'_>, signal: &str) -> PyResult<Vec<String>> {
        let d = self.design.borrow(py);
        let sig = d.signal_id(signal)?;
        let design = &d.c.design;
        Ok(self
            .df
            .fan_out(design, sig)
            .into_iter()
            .map(|s| analysis::signal_name(design, s, 0, u32::MAX))
            .collect())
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
                    clock: r
                        .clock
                        .map(|(c, _)| analysis::signal_name(design, c, 0, u32::MAX)),
                    edge: r.clock.map(|(_, e)| match e {
                        Edge::Pos => "posedge",
                        Edge::Neg => "negedge",
                        Edge::Both => "edge",
                        Edge::Any => "any",
                    }),
                    async_reset: reset(&r.async_reset),
                    sync_reset: reset(&r.sync_reset),
                    enables: r.enables.iter().map(|e| text(design, e)).collect(),
                    next: text(design, &r.next),
                }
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
                    signal: analysis::signal_name(design, m.signal, 0, u32::MAX),
                    states: m.states.iter().map(state).collect(),
                    reset: m.reset.as_ref().map(state),
                    transitions: m
                        .transitions
                        .iter()
                        .map(|t| Transition {
                            source: state(&t.source),
                            target: state(&t.target),
                            when: t.when.iter().map(|c| text(design, c)).collect(),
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
    blackbox_unknown = false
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
    let c = verilox::compile(&sources).map_err(|e| PyOSError::new_err(e.to_string()))?;
    Ok(Design {
        c,
        by_path: OnceCell::new(),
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
    m.add_class::<Instance>()?;
    m.add_class::<Port>()?;
    m.add_class::<Signal>()?;
    m.add_class::<Driver>()?;
    m.add_class::<Register>()?;
    m.add_class::<StateMachine>()?;
    m.add_class::<Transition>()?;
    m.add_class::<Rewriter>()?;
    Ok(())
}
