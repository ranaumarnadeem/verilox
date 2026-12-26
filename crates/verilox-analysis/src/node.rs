// SPDX-License-Identifier: Apache-2.0
use std::fmt::Write;

use verilox_const::LogicVec;
use verilox_elab::internal::logic_text;
use verilox_elab::ir::Expr;
use verilox_elab::{Design, SignalId, Ty};

use crate::select::write_select;

/// A symbolic value: what a signal holds after a process runs, in terms of
/// the values signals had when it started.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Node {
    /// Constant.
    Const(LogicVec),
    /// Bits `lsb..lsb + width` of a signal as the process found it.
    #[non_exhaustive]
    Signal {
        /// The signal.
        signal: SignalId,
        /// Lowest bit.
        lsb: u32,
        /// Number of bits.
        width: u32,
    },
    /// Bits of a signal at a position known only at run time, such as a
    /// memory read.
    #[non_exhaustive]
    Dynamic {
        /// The signal.
        signal: SignalId,
        /// Position.
        index: Box<Node>,
        /// Number of bits.
        width: u32,
    },
    /// Bits of a value at a position known only at run time.
    #[non_exhaustive]
    Select {
        /// The value.
        base: Box<Node>,
        /// Position.
        index: Box<Node>,
        /// Number of bits.
        width: u32,
    },
    /// Operator, function call or concatenation applied to operands.
    #[non_exhaustive]
    Op {
        /// Operator spelling (`&`, `==`, `{}`, `{4{}}`), or the function name.
        op: String,
        /// Operands; for a function, its arguments and then the signals it
        /// reads by name.
        args: Vec<Node>,
        /// Number of bits of the result. Operands with fewer bits than the
        /// operator works on are extended, with their sign when `signed`.
        width: u32,
        /// Whether it works on signed numbers; for a comparison, whether it
        /// compares them.
        signed: bool,
    },
    /// Bits of another value.
    #[non_exhaustive]
    Slice {
        /// The value.
        base: Box<Node>,
        /// Lowest bit.
        lsb: u32,
        /// Number of bits.
        width: u32,
    },
    /// `cond ? then : els`, from `?:`, `if` or `case`.
    #[non_exhaustive]
    Mux {
        /// Condition.
        cond: Box<Node>,
        /// Value when true.
        then_value: Box<Node>,
        /// Value when false.
        else_value: Box<Node>,
        /// From a `unique` statement: the conditions exclude each other.
        parallel: bool,
    },
    /// The target keeps its previous value on this path.
    Hold,
    /// A value the analysis does not model; operands keep dependencies.
    Unknown(Vec<Node>),
}

impl From<&Expr> for Node {
    /// The value of an expression outside a procedure, such as a port
    /// connection.
    fn from(expr: &Expr) -> Node {
        crate::exec::pure(expr)
    }
}

impl Node {
    /// Calls `f` on this node and every node below it.
    pub fn visit(&self, f: &mut impl FnMut(&Node)) {
        f(self);
        match self {
            Node::Const(_) | Node::Signal { .. } | Node::Hold => {}
            Node::Dynamic { index, .. } => index.visit(f),
            Node::Select { base, index, .. } => {
                base.visit(f);
                index.visit(f);
            }
            Node::Op { args, .. } | Node::Unknown(args) => {
                for a in args {
                    a.visit(f);
                }
            }
            Node::Slice { base, .. } => base.visit(f),
            Node::Mux {
                cond,
                then_value: then,
                else_value: els,
                ..
            } => {
                cond.visit(f);
                then.visit(f);
                els.visit(f);
            }
        }
    }

    /// Signals the value reads, data and conditions alike.
    pub fn signals(&self) -> Vec<SignalId> {
        let mut out = Vec::new();
        self.visit(&mut |n| match n {
            Node::Signal { signal: sig, .. } | Node::Dynamic { signal: sig, .. } => out.push(*sig),
            _ => {}
        });
        out.sort();
        out.dedup();
        out
    }

    /// A condition: an operator with a one-bit result.
    pub(crate) fn logic(op: &str, args: Vec<Node>) -> Node {
        Node::Op {
            op: op.into(),
            args,
            width: 1,
            signed: false,
        }
    }

    /// Number of bits, when the value alone says so.
    pub fn width(&self) -> Option<u32> {
        match self {
            Node::Const(v) => Some(v.width()),
            Node::Signal { width, .. }
            | Node::Dynamic { width, .. }
            | Node::Select { width, .. }
            | Node::Op { width, .. }
            | Node::Slice { width, .. } => Some(*width).filter(|w| *w != u32::MAX),
            Node::Mux {
                then_value,
                else_value,
                ..
            } => Some(then_value.width()?.max(else_value.width()?)),
            Node::Hold | Node::Unknown(_) => None,
        }
    }

    /// Whether some path keeps the previous value.
    pub fn holds(&self) -> bool {
        let mut found = false;
        self.visit(&mut |n| found |= matches!(n, Node::Hold));
        found
    }

    /// Whether some path drives high impedance. Operators turn z operands
    /// into x (LRM 11.4), so only values passed through unchanged count.
    pub fn has_z(&self) -> bool {
        match self {
            Node::Const(v) => (0..v.width()).any(|i| v.get(i) == verilox_const::Bit::Z),
            Node::Op { op, .. } if is_operator(op) => false,
            Node::Op { args, .. } | Node::Unknown(args) => args.iter().any(Node::has_z),
            Node::Slice { base, .. } | Node::Select { base, .. } => base.has_z(),
            Node::Mux {
                then_value,
                else_value,
                ..
            } => then_value.has_z() || else_value.has_z(),
            Node::Signal { .. } | Node::Dynamic { .. } | Node::Hold => false,
        }
    }

    /// Readable text, with signal names given by `name`.
    pub fn text(&self, name: &dyn Fn(SignalId, u32, u32) -> String) -> String {
        let mut out = String::new();
        self.write(&mut out, &|out: &mut String, s, lsb, w| {
            out.push_str(&name(s, lsb, w));
        });
        out
    }

    /// Appends the text to `out`, with signal names appended by `name`.
    fn write(&self, out: &mut String, name: &impl Fn(&mut String, SignalId, u32, u32)) {
        match self {
            Node::Const(v) => out.push_str(&logic_text(v)),
            Node::Signal { signal, lsb, width } => name(out, *signal, *lsb, *width),
            Node::Dynamic { signal, index, .. } => {
                name(out, *signal, 0, u32::MAX);
                out.push('[');
                index.write(out, name);
                out.push(']');
            }
            Node::Select { base, index, .. } => {
                base.write(out, name);
                out.push('[');
                index.write(out, name);
                out.push(']');
            }
            Node::Op { op, args, .. } => match (op.as_str(), args.as_slice()) {
                ("{}", _) => {
                    out.push('{');
                    write_list(out, args, name);
                    out.push('}');
                }
                (o, [a]) if is_operator(o) => {
                    out.push_str(o);
                    a.write(out, name);
                }
                (o, [a]) if is_replication(o) => {
                    out.push_str(o.trim_end_matches('}'));
                    match a {
                        Node::Op { op, args, .. } if op == "{}" => write_list(out, args, name),
                        _ => a.write(out, name),
                    }
                    out.push_str("}}");
                }
                (o, [a, b]) if is_operator(o) => {
                    out.push('(');
                    a.write(out, name);
                    out.push(' ');
                    out.push_str(o);
                    out.push(' ');
                    b.write(out, name);
                    out.push(')');
                }
                (o, _) => {
                    out.push_str(o);
                    out.push('(');
                    write_list(out, args, name);
                    out.push(')');
                }
            },
            Node::Slice { base, lsb, width } => {
                base.write(out, name);
                let hi = lsb.saturating_add(*width).saturating_sub(1);
                let _ = if *width == 1 {
                    write!(out, "[{lsb}]")
                } else {
                    write!(out, "[{hi}:{lsb}]")
                };
            }
            Node::Mux {
                cond,
                then_value,
                else_value,
                parallel,
            } => {
                out.push_str(if *parallel { "(unique " } else { "(" });
                cond.write(out, name);
                out.push_str(" ? ");
                then_value.write(out, name);
                out.push_str(" : ");
                else_value.write(out, name);
                out.push(')');
            }
            Node::Hold => out.push_str("hold"),
            Node::Unknown(args) => {
                out.push_str("unknown(");
                write_list(out, args, name);
                out.push(')');
            }
        }
    }
}

fn write_list(out: &mut String, args: &[Node], name: &impl Fn(&mut String, SignalId, u32, u32)) {
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        a.write(out, name);
    }
}

/// Appends the text of `node` with full signal names.
pub(crate) fn write_node(out: &mut String, design: &Design, node: &Node) {
    node.write(out, &|out: &mut String, s, lsb, w| {
        write_signal(out, design, s, lsb, w);
    });
}

/// Text of `node` with full signal names.
pub fn node_text(design: &Design, node: &Node) -> String {
    let mut out = String::new();
    write_node(&mut out, design, node);
    out
}

/// Whether `op` is an operator symbol, not the name of a function.
pub fn is_operator(op: &str) -> bool {
    op.chars().all(|c| "+-*/%&|^~!<>=?".contains(c))
}

/// Whether `op` is a replication, spelled `{4{}}`.
pub fn is_replication(op: &str) -> bool {
    op.starts_with('{') && op != "{}"
}

/// Full name of a signal, with the member or the select that gives bits
/// `lsb..lsb + width` when they are not the whole signal. Bits that no select
/// gives, such as parts of two array elements, are written `{high:low}`.
pub fn signal_name(design: &Design, sig: SignalId, lsb: u32, width: u32) -> String {
    let mut out = String::new();
    write_signal(&mut out, design, sig, lsb, width);
    out
}

/// Appends [`signal_name`] to `out`.
pub(crate) fn write_signal(out: &mut String, design: &Design, sig: SignalId, lsb: u32, width: u32) {
    let inst = &design[sig.instance()];
    out.push_str(&inst.path);
    out.push('.');
    let Some(s) = inst.signals.get(sig.index()) else {
        out.push('?');
        return;
    };
    out.push_str(&s.name);
    if width != u32::MAX && (lsb != 0 || width < total_width(&s.ty)) {
        write_select(out, &s.ty, lsb, width);
    }
}

/// Number of bits of a value of type `ty`, unpacked dimensions included.
pub(crate) fn total_width(ty: &Ty) -> u32 {
    ty.unpacked_sizes()
        .iter()
        .fold(ty.width(), |w, &n| w.saturating_mul(n))
}
