// SPDX-License-Identifier: Apache-2.0
use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::PyInt;
use verilox::analysis::{self, internal, Node};
use verilox::value::LogicVec;

use crate::{path, text, Design};

/// A value as a tree of operators over signals and constants.
#[pyclass(module = "verilox", frozen)]
pub struct Expr {
    design: Py<Design>,
    root: Arc<Node>,
    /// Which operand to take at each level on the way down from `root`.
    way: Vec<usize>,
}

fn operands(n: &Node) -> Vec<&Node> {
    match n {
        Node::Dynamic { index, .. } => vec![index],
        Node::Select { base, index, .. } => vec![base, index],
        Node::Op { args, .. } | Node::Unknown(args) => args.iter().collect(),
        Node::Slice { base, .. } => vec![base],
        Node::Mux {
            cond,
            then_value,
            else_value,
            ..
        } => vec![cond, then_value, else_value],
        _ => Vec::new(),
    }
}

impl Expr {
    pub(crate) fn new(design: Py<Design>, root: Arc<Node>) -> Expr {
        Expr {
            design,
            root,
            way: Vec::new(),
        }
    }

    fn node(&self) -> &Node {
        self.way
            .iter()
            .fold(&self.root, |n, &i| operands(n).get(i).copied().unwrap_or(n))
    }
}

fn number<'py>(py: Python<'py>, v: &LogicVec) -> PyResult<Option<Bound<'py, PyAny>>> {
    if !v.is_known() || v.width() == 0 {
        return Ok(None);
    }
    let int = py.get_type::<PyInt>();
    let n = int.call1((v.to_hex_string(), 16))?;
    let negative = v.is_signed() && v.get(v.width() - 1) == verilox::value::Bit::One;
    if !negative {
        return Ok(Some(n));
    }
    let all = int.call1((1,))?.lshift(v.width())?;
    Ok(Some(n.sub(all)?))
}

#[pymethods]
impl Expr {
    /// What the value is, which says what its operands are.
    #[getter]
    fn kind(&self) -> &'static str {
        match self.node() {
            Node::Const(_) => "constant",
            Node::Signal { .. } => "signal",
            Node::Dynamic { .. } => "element",
            Node::Select { .. } => "select",
            Node::Slice { .. } => "slice",
            Node::Op { op, .. } if op == "{}" => "concat",
            Node::Op { op, .. } if internal::is_operator(op) => "operator",
            Node::Op { op, .. } if internal::is_replication(op) => "replicate",
            Node::Op { .. } => "call",
            Node::Mux { .. } => "conditional",
            Node::Hold => "hold",
            _ => "unknown",
        }
    }

    /// The operator, or the name of the function that is called.
    #[getter]
    fn operator(&self) -> Option<String> {
        match self.node() {
            Node::Op { op, .. } if op != "{}" => Some(op.clone()),
            _ => None,
        }
    }

    /// The values it is made of.
    #[getter]
    fn operands(&self, py: Python<'_>) -> Vec<Expr> {
        let below = 0..operands(self.node()).len();
        below
            .map(|i| Expr {
                design: self.design.clone_ref(py),
                root: Arc::clone(&self.root),
                way: self.way.iter().copied().chain([i]).collect(),
            })
            .collect()
    }

    /// The bits of a signal that it reads, as text.
    #[getter]
    fn signal(&self) -> Option<String> {
        let design = &self.design.get().c.design;
        match self.node() {
            Node::Signal {
                signal, lsb, width, ..
            } => Some(analysis::signal_name(design, *signal, *lsb, *width)),
            Node::Dynamic { signal, .. } => Some(path(design, *signal)),
            _ => None,
        }
    }

    /// The path of the signal that it reads.
    #[getter]
    fn path(&self) -> Option<String> {
        match self.node() {
            Node::Signal { signal, .. } | Node::Dynamic { signal, .. } => {
                Some(path(&self.design.get().c.design, *signal))
            }
            _ => None,
        }
    }

    /// The lowest bit it takes.
    #[getter]
    fn lsb(&self) -> Option<u32> {
        match self.node() {
            Node::Signal { lsb, .. } | Node::Slice { lsb, .. } => Some(*lsb),
            _ => None,
        }
    }

    /// The number of bits, when it is known.
    #[getter]
    fn width(&self) -> Option<u32> {
        self.node().width()
    }

    /// Whether an operator works on signed numbers.
    #[getter]
    fn signed(&self) -> bool {
        matches!(self.node(), Node::Op { signed: true, .. })
    }

    /// The number a constant without x and z is.
    #[getter]
    fn value<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        match self.node() {
            Node::Const(v) => number(py, v),
            _ => Ok(None),
        }
    }

    fn __str__(&self) -> String {
        text(&self.design.get().c.design, self.node())
    }

    fn __repr__(&self) -> String {
        format!("<Expr {} {}>", self.kind(), self.__str__())
    }
}
