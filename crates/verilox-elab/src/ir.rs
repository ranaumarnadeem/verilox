// SPDX-License-Identifier: Apache-2.0
//! Elaborated IR: processes, statements and expressions with resolved
//! references, constant selects folded to bit ranges

use std::sync::Arc;

use verilox_const::LogicVec;
use verilox_span::Span;

use crate::InstanceId;

/// A net or variable: its instance and its index in
/// [`Instance::signals`](crate::Instance::signals).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SignalId {
    pub(crate) inst: InstanceId,
    pub(crate) index: u32,
}

impl SignalId {
    /// The signal at `index` in the signals of instance `instance`.
    pub fn new(instance: InstanceId, index: usize) -> SignalId {
        SignalId {
            inst: instance,
            index: u32::try_from(index).unwrap_or(u32::MAX),
        }
    }

    /// Instance that declares the signal.
    pub fn instance(self) -> InstanceId {
        self.inst
    }

    /// Index in the instance's signals.
    pub fn index(self) -> usize {
        self.index as usize
    }
}

/// Unary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)] // each variant is named after its operator
#[non_exhaustive]
pub enum UnaryOp {
    Plus,
    Neg,
    Not,
    LogNot,
    RedAnd,
    RedNand,
    RedOr,
    RedNor,
    RedXor,
    RedXnor,
}

/// Binary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)] // each variant is named after its operator
#[non_exhaustive]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    And,
    Or,
    Xor,
    Xnor,
    Shl,
    Shr,
    AShl,
    AShr,
    Eq,
    Ne,
    CaseEq,
    CaseNe,
    WildEq,
    WildNe,
    Lt,
    Le,
    Gt,
    Ge,
    LogAnd,
    LogOr,
    Implies,
    Iff,
}

impl BinaryOp {
    /// Source spelling.
    pub fn as_str(self) -> &'static str {
        use BinaryOp::*;
        match self {
            Add => "+",
            Sub => "-",
            Mul => "*",
            Div => "/",
            Mod => "%",
            Pow => "**",
            And => "&",
            Or => "|",
            Xor => "^",
            Xnor => "~^",
            Shl => "<<",
            Shr => ">>",
            AShl => "<<<",
            AShr => ">>>",
            Eq => "==",
            Ne => "!=",
            CaseEq => "===",
            CaseNe => "!==",
            WildEq => "==?",
            WildNe => "!=?",
            Lt => "<",
            Le => "<=",
            Gt => ">",
            Ge => ">=",
            LogAnd => "&&",
            LogOr => "||",
            Implies => "->",
            Iff => "<->",
        }
    }
}

impl UnaryOp {
    /// Source spelling.
    pub fn as_str(self) -> &'static str {
        use UnaryOp::*;
        match self {
            Plus => "+",
            Neg => "-",
            Not => "~",
            LogNot => "!",
            RedAnd => "&",
            RedNand => "~&",
            RedOr => "|",
            RedNor => "~|",
            RedXor => "^",
            RedXnor => "~^",
        }
    }
}

/// An expression with resolved references.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Expr {
    /// What the expression is.
    pub kind: ExprKind,
    /// Self-determined width.
    pub width: u32,
    /// Self-determined signedness.
    pub signed: bool,
    /// Source location.
    pub span: Span,
}

/// Kinds of [`Expr`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ExprKind {
    /// Constant, folded from literals, parameters and constant functions.
    Const(LogicVec),
    /// Bits `lsb..lsb + width` of a signal. Unpacked arrays are laid out
    /// with the leftmost element in the highest bits.
    #[non_exhaustive]
    Signal {
        /// The signal.
        signal: SignalId,
        /// Lowest bit.
        lsb: u32,
    },
    /// A select of `width` bits of a signal at a position known only at run
    /// time.
    #[non_exhaustive]
    Dynamic {
        /// The signal.
        signal: SignalId,
        /// Index expression as written; indexes of several unpacked
        /// dimensions are combined into one.
        index: Box<Expr>,
        /// Lowest selected bit of the signal: `bias + stride * index`.
        stride: i64,
        /// See `stride`.
        bias: i64,
    },
    /// A variable local to a procedure, such as a loop variable.
    Local(String),
    /// Bits `lsb..lsb + width` of a variable local to a procedure.
    #[non_exhaustive]
    LocalBits {
        /// The local.
        name: String,
        /// Lowest bit.
        lsb: u32,
    },
    /// Bits `lsb..lsb + width` of a value.
    #[non_exhaustive]
    Slice {
        /// The value.
        base: Box<Expr>,
        /// Lowest bit.
        lsb: u32,
    },
    /// `width` bits of a value at a position known only at run time.
    #[non_exhaustive]
    Select {
        /// The value.
        base: Box<Expr>,
        /// Index expression as written.
        index: Box<Expr>,
        /// Lowest selected bit of the value: `bias + stride * index`.
        stride: i64,
        /// See `stride`.
        bias: i64,
    },
    /// Unary operation.
    Unary(UnaryOp, Box<Expr>),
    /// Binary operation.
    Binary(BinaryOp, Box<Expr>, Box<Expr>),
    /// `c ? a : b`.
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    /// Concatenation, most significant first.
    Concat(Vec<Expr>),
    /// `{n{...}}`.
    Replicate(u32, Box<Expr>),
    /// Function or system function call; the result depends on the
    /// arguments.
    Call(String, Vec<Expr>),
    /// A construct the IR does not model; its operands keep their
    /// dependencies.
    Opaque(Vec<Expr>),
}

impl Expr {
    /// Calls `f` on this expression and every subexpression.
    pub fn visit(&self, f: &mut impl FnMut(&Expr)) {
        f(self);
        match &self.kind {
            ExprKind::Const(_)
            | ExprKind::Signal { .. }
            | ExprKind::Local(_)
            | ExprKind::LocalBits { .. } => {}
            ExprKind::Dynamic { index, .. } => index.visit(f),
            ExprKind::Slice { base, .. } => base.visit(f),
            ExprKind::Select { base, index, .. } => {
                base.visit(f);
                index.visit(f);
            }
            ExprKind::Unary(_, a) | ExprKind::Replicate(_, a) => a.visit(f),
            ExprKind::Binary(_, a, b) => {
                a.visit(f);
                b.visit(f);
            }
            ExprKind::Cond(c, a, b) => {
                c.visit(f);
                a.visit(f);
                b.visit(f);
            }
            ExprKind::Concat(v) | ExprKind::Call(_, v) | ExprKind::Opaque(v) => {
                for e in v {
                    e.visit(f);
                }
            }
        }
    }

    pub(crate) fn visit_signals_mut(&mut self, f: &mut impl FnMut(&mut SignalId)) {
        match &mut self.kind {
            ExprKind::Const(_) | ExprKind::Local(_) | ExprKind::LocalBits { .. } => {}
            ExprKind::Signal { signal, .. } => f(signal),
            ExprKind::Dynamic { signal, index, .. } => {
                f(signal);
                index.visit_signals_mut(f);
            }
            ExprKind::Slice { base, .. } => base.visit_signals_mut(f),
            ExprKind::Select { base, index, .. } => {
                base.visit_signals_mut(f);
                index.visit_signals_mut(f);
            }
            ExprKind::Unary(_, a) | ExprKind::Replicate(_, a) => a.visit_signals_mut(f),
            ExprKind::Binary(_, a, b) => {
                a.visit_signals_mut(f);
                b.visit_signals_mut(f);
            }
            ExprKind::Cond(c, a, b) => {
                c.visit_signals_mut(f);
                a.visit_signals_mut(f);
                b.visit_signals_mut(f);
            }
            ExprKind::Concat(v) | ExprKind::Call(_, v) | ExprKind::Opaque(v) => {
                for e in v {
                    e.visit_signals_mut(f);
                }
            }
        }
    }

    /// Signals read by the expression.
    pub fn signals(&self) -> Vec<SignalId> {
        let mut out = Vec::new();
        self.visit(&mut |e| match &e.kind {
            ExprKind::Signal { signal: sig, .. } | ExprKind::Dynamic { signal: sig, .. } => {
                out.push(*sig)
            }
            _ => {}
        });
        out.sort();
        out.dedup();
        out
    }
}

/// `unique`, `unique0` or `priority` on an `if` or `case`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Qualifier {
    /// No qualifier.
    None,
    /// `unique`: branches are mutually exclusive and one is taken.
    Unique,
    /// `unique0`: branches are mutually exclusive.
    Unique0,
    /// `priority`: one branch is taken, in order.
    Priority,
}

/// Kind of `case` statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CaseKind {
    /// `case`.
    Case,
    /// `casez`.
    Casez,
    /// `casex`.
    Casex,
    /// `case ... inside`.
    Inside,
}

/// One labelled branch of a `case`.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct CaseItem {
    /// Labels.
    pub labels: Vec<Expr>,
    /// Statement.
    pub body: Stmt,
}

/// A procedural statement with resolved references.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Stmt {
    /// Assignment to the concatenation of targets, most significant first.
    /// Targets are `Signal`, `Dynamic`, `Local` and `LocalBits` expressions,
    /// or a `Slice` or `Select` of a target. A constant target is a select
    /// outside the signal, which nothing is written to.
    #[non_exhaustive]
    Assign {
        /// Targets.
        lhs: Vec<Expr>,
        /// Value.
        rhs: Expr,
        /// `=` rather than `<=`.
        blocking: bool,
        /// Source location.
        span: Span,
    },
    /// `if`.
    #[non_exhaustive]
    If {
        /// Condition.
        cond: Expr,
        /// Taken branch.
        then_branch: Box<Stmt>,
        /// `else` branch.
        else_branch: Option<Box<Stmt>>,
        /// Qualifier.
        qualifier: Qualifier,
    },
    /// `case`.
    #[non_exhaustive]
    Case {
        /// Selector.
        selector: Expr,
        /// Labelled branches in order.
        items: Vec<CaseItem>,
        /// `default` branch.
        default: Option<Box<Stmt>>,
        /// Kind.
        kind: CaseKind,
        /// Qualifier.
        qualifier: Qualifier,
        /// Declared complete by `(* full_case *)`, `unique` or `priority`:
        /// values no label matches do not occur.
        full: bool,
        /// Declared exclusive by `(* parallel_case *)`, `unique` or
        /// `unique0`: no value matches two items.
        parallel: bool,
    },
    /// Statements in order.
    Block(Vec<Stmt>),
    /// A loop that could not be unrolled.
    #[non_exhaustive]
    Loop {
        /// What one iteration does, when its condition holds.
        body: Box<Stmt>,
        /// Location.
        span: Span,
    },
    /// Call of a system task, or of a task that could not be expanded: one
    /// that is recursive, has delays or is not a name in scope.
    Call(String, Vec<Expr>),
    /// `return` in a function body, with the returned value.
    Return(Option<Expr>),
    /// No effect.
    Null,
}

impl Stmt {
    pub(crate) fn visit_signals_mut(&mut self, f: &mut impl FnMut(&mut SignalId)) {
        match self {
            Stmt::Assign { lhs, rhs, .. } => {
                for e in lhs {
                    e.visit_signals_mut(f);
                }
                rhs.visit_signals_mut(f);
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                cond.visit_signals_mut(f);
                then_branch.visit_signals_mut(f);
                if let Some(s) = else_branch {
                    s.visit_signals_mut(f);
                }
            }
            Stmt::Case {
                selector,
                items,
                default,
                ..
            } => {
                selector.visit_signals_mut(f);
                for item in items {
                    for e in &mut item.labels {
                        e.visit_signals_mut(f);
                    }
                    item.body.visit_signals_mut(f);
                }
                if let Some(s) = default {
                    s.visit_signals_mut(f);
                }
            }
            Stmt::Block(v) => {
                for s in v {
                    s.visit_signals_mut(f);
                }
            }
            Stmt::Loop { body, .. } => body.visit_signals_mut(f),
            Stmt::Call(_, v) => {
                for e in v {
                    e.visit_signals_mut(f);
                }
            }
            Stmt::Return(Some(e)) => e.visit_signals_mut(f),
            Stmt::Return(None) | Stmt::Null => {}
        }
    }
}

/// Edge of an event control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// `posedge`.
    Pos,
    /// `negedge`.
    Neg,
    /// `edge`.
    Both,
    /// Any change.
    Any,
}

/// One event of a sensitivity list.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Event {
    /// Edge.
    pub edge: Edge,
    /// Watched expression.
    pub expr: Expr,
}

/// Kind of process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProcessKind {
    /// Continuous assignment, net declaration assignment or gate.
    Continuous,
    /// `always`.
    Always,
    /// `always_comb`.
    AlwaysComb,
    /// `always_ff`.
    AlwaysFf,
    /// `always_latch`.
    AlwaysLatch,
    /// `initial`.
    Initial,
    /// `final`.
    Final,
}

impl ProcessKind {
    /// The keyword: `assign` for continuous assignments, otherwise
    /// `always`, `always_comb`, `always_ff`, `always_latch`, `initial` or
    /// `final`.
    pub fn as_str(self) -> &'static str {
        match self {
            ProcessKind::Continuous => "assign",
            ProcessKind::Always => "always",
            ProcessKind::AlwaysComb => "always_comb",
            ProcessKind::AlwaysFf => "always_ff",
            ProcessKind::AlwaysLatch => "always_latch",
            ProcessKind::Initial => "initial",
            ProcessKind::Final => "final",
        }
    }
}

/// A function or task an instance calls, lowered with the instance's
/// parameters. The arguments and the result are locals of the body. A task
/// is kept only where it calls itself, as `Stmt::Call` cannot expand it.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Function {
    /// The name `ExprKind::Call` uses for it.
    pub name: String,
    /// The local that holds the result: the declared name.
    pub result: String,
    /// Arguments, in declaration order.
    pub args: Vec<FunctionArg>,
    /// A task, called by `Stmt::Call` with an argument for each of `args`;
    /// it has no result.
    pub task: bool,
    /// Width of the result.
    pub width: u32,
    /// Signedness of the result.
    pub signed: bool,
    /// The body.
    pub body: Stmt,
    /// The declaration.
    pub span: Span,
}

/// An argument of a [`Function`].
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct FunctionArg {
    /// Name, as a local of the body.
    pub name: String,
    /// Width.
    pub width: u32,
    /// Signedness.
    pub signed: bool,
    /// Direction: an output or inout argument is a target in the call.
    pub direction: crate::Direction,
}

/// A continuous assignment or procedural block of an instance.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Process {
    /// Kind.
    pub kind: ProcessKind,
    /// Sensitivity list; empty for `@*`, `always_comb` and continuous
    /// assignments.
    pub events: Vec<Event>,
    /// Body.
    pub body: Stmt,
    /// Generate scope, relative to the instance.
    pub scope: String,
    /// Source location.
    pub span: Span,
}

impl Process {
    pub(crate) fn visit_signals_mut(&mut self, f: &mut impl FnMut(&mut SignalId)) {
        for e in &mut self.events {
            e.expr.visit_signals_mut(f);
        }
        self.body.visit_signals_mut(f);
    }
}

/// A port connection of an instance, as an expression in the parent.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Connection {
    /// Port name; the position for unnamed black-box connections.
    pub port: Arc<str>,
    /// Connected expression; `None` when left open.
    pub expr: Option<Expr>,
    /// The connection, or the instantiation when it has none for the port.
    pub span: Span,
}
