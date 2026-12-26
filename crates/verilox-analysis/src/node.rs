// SPDX-License-Identifier: Apache-2.0
use std::fmt::Write;

use verilox_const::LogicVec;
use verilox_elab::internal::logic_text;
use verilox_elab::ir::Expr;
use verilox_elab::{Design, SignalId, Ty};
use verilox_span::internal::on_large_stack;

use crate::select::write_select;

/// A symbolic value: what a signal holds after a process runs, in terms of
/// the values signals had when it started.
#[derive(Debug, PartialEq)]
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
        /// Bits between two positions, negative when a higher index is
        /// further down.
        stride: i64,
        /// Lowest bit at index 0.
        bias: i64,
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
        /// Bits between two positions, negative when a higher index is
        /// further down.
        stride: i64,
        /// Lowest bit at index 0.
        bias: i64,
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

/// How deep values may nest before they are walked on a large stack.
const SHALLOW: usize = 256;

impl Clone for Node {
    fn clone(&self) -> Node {
        self.copy(0)
    }
}

impl Drop for Node {
    /// Dropping the operands in place would recurse as deep as they nest.
    fn drop(&mut self) {
        let mut open = Vec::new();
        self.detach(&mut open);
        while let Some(mut n) = open.pop() {
            n.detach(&mut open);
        }
    }
}

impl Node {
    fn copy(&self, depth: usize) -> Node {
        if depth == SHALLOW {
            return on_large_stack(|| self.copy(SHALLOW + 1));
        }
        let of = |n: &Node| n.copy(depth + 1);
        let boxed = |n: &Node| Box::new(of(n));
        match self {
            Node::Const(v) => Node::Const(v.clone()),
            Node::Signal { signal, lsb, width } => Node::Signal {
                signal: *signal,
                lsb: *lsb,
                width: *width,
            },
            Node::Dynamic {
                signal,
                index,
                width,
                stride,
                bias,
            } => Node::Dynamic {
                signal: *signal,
                index: boxed(index),
                width: *width,
                stride: *stride,
                bias: *bias,
            },
            Node::Select {
                base,
                index,
                width,
                stride,
                bias,
            } => Node::Select {
                base: boxed(base),
                index: boxed(index),
                width: *width,
                stride: *stride,
                bias: *bias,
            },
            Node::Op {
                op,
                args,
                width,
                signed,
            } => Node::Op {
                op: op.clone(),
                args: args.iter().map(of).collect(),
                width: *width,
                signed: *signed,
            },
            Node::Slice { base, lsb, width } => Node::Slice {
                base: boxed(base),
                lsb: *lsb,
                width: *width,
            },
            Node::Mux {
                cond,
                then_value,
                else_value,
                parallel,
            } => Node::Mux {
                cond: boxed(cond),
                then_value: boxed(then_value),
                else_value: boxed(else_value),
                parallel: *parallel,
            },
            Node::Hold => Node::Hold,
            Node::Unknown(args) => Node::Unknown(args.iter().map(of).collect()),
        }
    }

    /// Appends the operands, last one first.
    fn push_operands<'a>(&'a self, out: &mut Vec<&'a Node>) {
        match self {
            Node::Const(_) | Node::Signal { .. } | Node::Hold => {}
            Node::Dynamic { index: n, .. } | Node::Slice { base: n, .. } => out.push(n),
            Node::Select { base, index, .. } => out.extend([&**index, &**base]),
            Node::Op { args, .. } | Node::Unknown(args) => out.extend(args.iter().rev()),
            Node::Mux {
                cond,
                then_value,
                else_value,
                ..
            } => out.extend([&**else_value, &**then_value, &**cond]),
        }
    }

    fn is_leaf(&self) -> bool {
        match self {
            Node::Const(_) | Node::Signal { .. } | Node::Hold => true,
            Node::Op { args, .. } | Node::Unknown(args) => args.is_empty(),
            _ => false,
        }
    }

    /// Moves the operands that have operands of their own to `out`.
    fn detach(&mut self, out: &mut Vec<Node>) {
        let mut take = |n: &mut Node| {
            if !n.is_leaf() {
                out.push(n.take());
            }
        };
        match self {
            Node::Const(_) | Node::Signal { .. } | Node::Hold => {}
            Node::Dynamic { index: n, .. } | Node::Slice { base: n, .. } => take(n),
            Node::Select { base, index, .. } => {
                take(base);
                take(index);
            }
            Node::Op { args, .. } | Node::Unknown(args) => args.iter_mut().for_each(take),
            Node::Mux {
                cond,
                then_value,
                else_value,
                ..
            } => {
                take(cond);
                take(then_value);
                take(else_value);
            }
        }
    }

    /// The value, with nothing left in its place.
    pub(crate) fn take(&mut self) -> Node {
        std::mem::replace(self, Node::Hold)
    }

    /// Whether the value, of `nodes` nodes, nests too deeply to recurse on
    /// any thread.
    pub(crate) fn is_deep(&self, nodes: usize) -> bool {
        if nodes <= SHALLOW {
            return false;
        }
        let mut level = vec![self];
        for _ in 0..SHALLOW {
            let mut below = Vec::new();
            level.iter().for_each(|n| n.push_operands(&mut below));
            if below.is_empty() {
                return false;
            }
            level = below;
        }
        true
    }

    /// Calls `f` on this node and every node below it.
    pub fn visit(&self, f: &mut impl FnMut(&Node)) {
        let mut open = Vec::new();
        let mut n = self;
        loop {
            f(n);
            n.push_operands(&mut open);
            n = match open.pop() {
                Some(next) => next,
                None => return,
            };
        }
    }

    /// Signals the value reads, data and conditions alike.
    pub fn signals(&self) -> Vec<SignalId> {
        let mut out = Vec::new();
        self.add_signals(&mut out);
        out
    }

    /// Puts the signals it reads into the empty list `out`, and returns the
    /// number of nodes.
    pub(crate) fn add_signals(&self, out: &mut Vec<SignalId>) -> usize {
        let mut nodes = 0;
        self.visit(&mut |n| {
            nodes += 1;
            if let Node::Signal { signal, .. } | Node::Dynamic { signal, .. } = n {
                out.push(*signal);
            }
        });
        out.sort();
        out.dedup();
        nodes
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
        let mut widest = 0;
        let mut open = Vec::new();
        let mut n = self;
        loop {
            let own = match n {
                Node::Mux {
                    then_value,
                    else_value,
                    ..
                } => {
                    open.push(&**else_value);
                    n = then_value;
                    continue;
                }
                Node::Const(v) => v.width(),
                Node::Signal { width, .. }
                | Node::Dynamic { width, .. }
                | Node::Select { width, .. }
                | Node::Op { width, .. }
                | Node::Slice { width, .. }
                    if *width != u32::MAX =>
                {
                    *width
                }
                _ => return None,
            };
            widest = widest.max(own);
            match open.pop() {
                Some(next) => n = next,
                None => return Some(widest),
            }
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
        let mut open = vec![self];
        while let Some(n) = open.pop() {
            match n {
                Node::Const(v) => {
                    if (0..v.width()).any(|i| v.get(i) == verilox_const::Bit::Z) {
                        return true;
                    }
                }
                Node::Op { op, .. } if is_operator(op) => {}
                Node::Op { args, .. } | Node::Unknown(args) => open.extend(args),
                Node::Slice { base, .. } | Node::Select { base, .. } => open.push(base),
                Node::Mux {
                    then_value,
                    else_value,
                    ..
                } => open.extend([&**then_value, &**else_value]),
                Node::Signal { .. } | Node::Dynamic { .. } | Node::Hold => {}
            }
        }
        false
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
        // Values begun, each with the number of its operands written.
        let mut open: Vec<(&Node, usize)> = Vec::new();
        let mut at = (self, 0);
        loop {
            let (node, written) = at;
            at = match node.write_step(written, out, name) {
                Some(operand) => {
                    open.push((node, written + 1));
                    (operand, 0)
                }
                None => match open.pop() {
                    Some(rest) => rest,
                    None => return,
                },
            };
        }
    }

    /// Appends the text up to the operand after the first `written` ones and
    /// returns that operand, or appends the end of the text.
    fn write_step(
        &self,
        written: usize,
        out: &mut String,
        name: &impl Fn(&mut String, SignalId, u32, u32),
    ) -> Option<&Node> {
        let mut then = |text: &str, next| {
            out.push_str(text);
            next
        };
        match self {
            Node::Const(v) => then(&logic_text(v), None),
            Node::Signal { signal, lsb, width } => {
                name(out, *signal, *lsb, *width);
                None
            }
            Node::Dynamic { signal, index, .. } => {
                if written > 0 {
                    return then("]", None);
                }
                name(out, *signal, 0, u32::MAX);
                out.push('[');
                Some(index)
            }
            Node::Select { base, index, .. } => match written {
                0 => Some(base),
                1 => then("[", Some(index)),
                _ => then("]", None),
            },
            Node::Op { op, args, .. } => match (op.as_str(), args.as_slice()) {
                ("{}", _) => write_list(out, "{", args, written, "}"),
                (o, [a]) if is_operator(o) => match written {
                    0 => then(o, Some(a)),
                    _ => None,
                },
                (o, [a]) if is_replication(o) => {
                    let copied = match a {
                        Node::Op { op, args, .. } if op == "{}" => args,
                        _ => args,
                    };
                    write_list(out, o.trim_end_matches('}'), copied, written, "}}")
                }
                (o, [a, b]) if is_operator(o) => match written {
                    0 => then("(", Some(a)),
                    1 => {
                        out.push(' ');
                        out.push_str(o);
                        out.push(' ');
                        Some(b)
                    }
                    _ => then(")", None),
                },
                (o, _) => {
                    if written == 0 {
                        out.push_str(o);
                    }
                    write_list(out, "(", args, written, ")")
                }
            },
            Node::Slice { base, lsb, width } => {
                if written == 0 {
                    return Some(base);
                }
                let hi = lsb.saturating_add(*width).saturating_sub(1);
                let _ = if *width == 1 {
                    write!(out, "[{lsb}]")
                } else {
                    write!(out, "[{hi}:{lsb}]")
                };
                None
            }
            Node::Mux {
                cond,
                then_value,
                else_value,
                parallel,
            } => match written {
                0 => then(if *parallel { "(unique " } else { "(" }, Some(cond)),
                1 => then(" ? ", Some(then_value)),
                2 => then(" : ", Some(else_value)),
                _ => then(")", None),
            },
            Node::Hold => then("hold", None),
            Node::Unknown(args) => write_list(out, "unknown(", args, written, ")"),
        }
    }
}

/// [`Node::write_step`] of a list between `open` and `close`.
fn write_list<'a>(
    out: &mut String,
    open: &str,
    args: &'a [Node],
    written: usize,
    close: &str,
) -> Option<&'a Node> {
    if written == 0 {
        out.push_str(open);
    }
    let next = args.get(written);
    out.push_str(match next {
        Some(_) if written == 0 => "",
        Some(_) => ", ",
        None => close,
    });
    next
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
pub fn total_width(ty: &Ty) -> u32 {
    ty.unpacked_sizes()
        .iter()
        .fold(ty.width(), |w, &n| w.saturating_mul(n))
}
