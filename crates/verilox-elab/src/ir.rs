// SPDX-License-Identifier: Apache-2.0
//! Elaborated IR: processes, statements and expressions with resolved
//! references, constant selects folded to bit ranges

use verilox_const::LogicVec;
use verilox_span::Span;

use crate::InstanceId;

/// A net or variable: its instance and its index in
/// [`Instance::signals`](crate::Instance::signals).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SignalId {
    /// Instance that declares the signal.
    pub inst: InstanceId,
    /// Index in the instance's signals.
    pub index: usize,
}

/// Unary operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)] // each variant is named after its operator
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
pub enum ExprKind {
    /// Constant, folded from literals, parameters and constant functions.
    Const(LogicVec),
    /// Bits `lsb..lsb + width` of a signal. Unpacked arrays are laid out
    /// with the leftmost element in the highest bits.
    Signal {
        /// The signal.
        sig: SignalId,
        /// Lowest bit.
        lsb: u32,
    },
    /// A select of `width` bits at a position known only at run time.
    Dynamic {
        /// The signal.
        sig: SignalId,
        /// Index expression as written.
        index: Box<Expr>,
    },
    /// A variable local to a procedure, such as a loop variable.
    Local(String),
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
            ExprKind::Const(_) | ExprKind::Signal { .. } | ExprKind::Local(_) => {}
            ExprKind::Dynamic { index, .. } => index.visit(f),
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

    /// Signals read by the expression.
    pub fn signals(&self) -> Vec<SignalId> {
        let mut out = Vec::new();
        self.visit(&mut |e| match &e.kind {
            ExprKind::Signal { sig, .. } | ExprKind::Dynamic { sig, .. } => out.push(*sig),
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
pub struct CaseItem {
    /// Labels.
    pub labels: Vec<Expr>,
    /// Statement.
    pub body: Stmt,
}

/// A procedural statement with resolved references.
#[derive(Clone, Debug, PartialEq)]
pub enum Stmt {
    /// Assignment to the concatenation of targets, most significant first.
    /// Targets are `Signal`, `Dynamic` or `Local` expressions.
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
    If {
        /// Condition.
        cond: Expr,
        /// Taken branch.
        then: Box<Stmt>,
        /// `else` branch.
        els: Option<Box<Stmt>>,
        /// Qualifier.
        qualifier: Qualifier,
    },
    /// `case`.
    Case {
        /// Selector.
        sel: Expr,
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
    },
    /// Statements in order.
    Block(Vec<Stmt>),
    /// A loop that could not be unrolled; the body is kept once.
    Loop(Box<Stmt>),
    /// Task or system task call.
    Call(String, Vec<Expr>),
    /// No effect.
    Null,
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
pub struct Event {
    /// Edge.
    pub edge: Edge,
    /// Watched expression.
    pub expr: Expr,
}

/// Kind of process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// A continuous assignment or procedural block of an instance.
#[derive(Clone, Debug, PartialEq)]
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

/// A port connection of an instance, as an expression in the parent.
#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    /// Port name; the position for unnamed black-box connections.
    pub port: String,
    /// Connected expression; `None` when left open.
    pub expr: Option<Expr>,
    /// Source location.
    pub span: Span,
}
