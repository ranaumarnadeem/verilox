// SPDX-License-Identifier: Apache-2.0
use verilox_const::LogicVec;
use verilox_elab::ir::Expr;
use verilox_elab::{Design, SignalId, Value};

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
        /// Operator spelling (`&`, `==`, `{}`), or the function name.
        op: String,
        /// Operands; for a function, its arguments and then the signals it
        /// reads by name.
        args: Vec<Node>,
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
        match self {
            Node::Const(v) => Value::Logic(v.clone()).display(),
            Node::Signal {
                signal: sig,
                lsb,
                width,
            } => name(*sig, *lsb, *width),
            Node::Dynamic {
                signal: sig, index, ..
            } => {
                let base = name(*sig, 0, u32::MAX);
                format!("{base}[{}]", index.text(name))
            }
            Node::Select { base, index, .. } => {
                format!("{}[{}]", base.text(name), index.text(name))
            }
            Node::Op { op, args } => match (op.as_str(), args.as_slice()) {
                ("{}", _) => {
                    let parts: Vec<String> = args.iter().map(|a| a.text(name)).collect();
                    format!("{{{}}}", parts.join(", "))
                }
                (o, [a]) if is_operator(o) => format!("{o}{}", a.text(name)),
                (o, [a, b]) if is_operator(o) => {
                    format!("({} {o} {})", a.text(name), b.text(name))
                }
                (o, _) => {
                    let parts: Vec<String> = args.iter().map(|a| a.text(name)).collect();
                    format!("{o}({})", parts.join(", "))
                }
            },
            Node::Slice { base, lsb, width } => {
                let hi = lsb.saturating_add(*width).saturating_sub(1);
                if *width == 1 {
                    format!("{}[{lsb}]", base.text(name))
                } else {
                    format!("{}[{hi}:{lsb}]", base.text(name))
                }
            }
            Node::Mux {
                cond,
                then_value: then,
                else_value: els,
                parallel,
            } => {
                let q = if *parallel { "unique " } else { "" };
                format!(
                    "({q}{} ? {} : {})",
                    cond.text(name),
                    then.text(name),
                    els.text(name)
                )
            }
            Node::Hold => "hold".to_string(),
            Node::Unknown(args) => {
                let parts: Vec<String> = args.iter().map(|a| a.text(name)).collect();
                format!("unknown({})", parts.join(", "))
            }
        }
    }
}

fn is_operator(op: &str) -> bool {
    op.chars().all(|c| "+-*/%&|^~!<>=?".contains(c))
}

/// Full name of a signal with a bit range when it is not the whole signal.
pub fn signal_name(design: &Design, sig: SignalId, lsb: u32, width: u32) -> String {
    let inst = &design[sig.instance()];
    let Some(s) = inst.signals.get(sig.index()) else {
        return format!("{}.?", inst.path);
    };
    let total =
        s.ty.unpacked_sizes()
            .iter()
            .fold(s.ty.width(), |w, &n| w.saturating_mul(n));
    let base = format!("{}.{}", inst.path, s.name);
    if width == u32::MAX || (lsb == 0 && width >= total) {
        return base;
    }
    let (msb_idx, lsb_idx) = s.ty.msb_lsb();
    let simple = s.ty.unpacked.is_empty() && s.ty.packed.len() <= 1 && s.ty.members.is_empty();
    let index = |bit: u32| -> i64 {
        if simple && msb_idx >= lsb_idx {
            lsb_idx + i64::from(bit)
        } else if simple {
            lsb_idx - i64::from(bit)
        } else {
            i64::from(bit)
        }
    };
    let hi = index(lsb.saturating_add(width).saturating_sub(1));
    let lo = index(lsb);
    if width == 1 {
        format!("{base}[{lo}]")
    } else {
        format!("{base}[{hi}:{lo}]")
    }
}
