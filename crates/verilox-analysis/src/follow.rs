// SPDX-License-Identifier: Apache-2.0
use std::collections::HashMap;
use std::hash::BuildHasherDefault;

use verilox_const::Bit;
use verilox_elab::SignalId;

use crate::cone::is_state;
use crate::dataflow::{Dataflow, DriverKind, Origin};
use crate::node::{is_replication, Mix, Node, NodeRef};

/// What one bit of a value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Term {
    Const(bool),
    Copy {
        signal: SignalId,
        bit: u32,
        inverted: bool,
    },
    Logic,
}

impl Term {
    fn not(self) -> Term {
        match self {
            Term::Const(b) => Term::Const(!b),
            Term::Copy {
                signal,
                bit,
                inverted,
            } => Term::Copy {
                signal,
                bit,
                inverted: !inverted,
            },
            Term::Logic => Term::Logic,
        }
    }

    fn and(self, other: Term) -> Term {
        match (self, other) {
            (Term::Const(false), _) | (_, Term::Const(false)) => Term::Const(false),
            (Term::Const(true), t) | (t, Term::Const(true)) => t,
            (a, b) if a == b => a,
            _ => Term::Logic,
        }
    }

    fn xor(self, other: Term) -> Term {
        match (self, other) {
            (Term::Const(c), t) | (t, Term::Const(c)) => match c {
                true => t.not(),
                false => t,
            },
            _ => Term::Logic,
        }
    }
}

/// Values with more bits are not looked at bit by bit.
const BITS: u32 = 64;

/// Whether bits `0..width` all hold what `bit` asks for.
fn all(width: u32, bit: impl FnMut(u32) -> Term) -> Term {
    if width > BITS {
        return Term::Logic;
    }
    (0..width).map(bit).fold(Term::Const(true), Term::and)
}

/// Bit `at` of a value.
pub(crate) fn bit_of(n: &NodeRef, at: u32) -> Term {
    Bits::default().of(n, at)
}

/// The bits of the parts that were looked at.
#[derive(Default)]
struct Bits(HashMap<(*const Node, u32), Term, BuildHasherDefault<Mix>>);

impl Bits {
    /// Bit `at` of an operand of an operator that extends it.
    fn operand(&mut self, n: &NodeRef, at: u32, signed: bool) -> Term {
        match n.width() {
            Some(w) if at < w => self.of(n, at),
            Some(w) if signed && w > 0 => self.of(n, w - 1),
            Some(_) => Term::Const(false),
            None => Term::Logic,
        }
    }

    /// Whether any bit of a condition is 1.
    fn truth(&mut self, n: &NodeRef) -> Term {
        let width = n.width().unwrap_or(u32::MAX);
        all(width, |i| self.of(n, i).not()).not()
    }

    fn equal(&mut self, a: &NodeRef, b: &NodeRef, signed: bool) -> Term {
        let width = a.width().max(b.width()).unwrap_or(u32::MAX);
        all(width, |i| {
            let bit = self.operand(a, i, signed);
            bit.xor(self.operand(b, i, signed)).not()
        })
    }

    fn of(&mut self, n: &NodeRef, at: u32) -> Term {
        let part = n.part().map(|p| (p, at));
        if let Some(known) = part.and_then(|p| self.0.get(&p)) {
            return *known;
        }
        let out = self.look(n, at);
        self.0.extend(part.map(|p| (p, out)));
        out
    }

    fn look(&mut self, n: &Node, at: u32) -> Term {
        let copy = |signal: SignalId, bit: u32| Term::Copy {
            signal,
            bit,
            inverted: false,
        };
        match n {
            Node::Const(v) if at >= v.width() => Term::Const(false),
            Node::Const(v) => match v.get(at) {
                Bit::Zero => Term::Const(false),
                Bit::One => Term::Const(true),
                _ => Term::Logic,
            },
            Node::Signal { width, .. } | Node::Slice { width, .. } | Node::Op { width, .. }
                if at >= *width =>
            {
                Term::Const(false)
            }
            Node::Signal { signal, lsb, .. } => copy(*signal, lsb.saturating_add(at)),
            Node::Slice { base, lsb, .. } => self.of(base, lsb.saturating_add(at)),
            Node::Mux {
                cond,
                then_value,
                else_value,
                ..
            } => match (self.of(then_value, at), self.of(else_value, at)) {
                (a, b) if a == b => a,
                (Term::Const(a), Term::Const(_)) => self.truth(cond).xor(Term::Const(!a)),
                _ => Term::Logic,
            },
            Node::Op {
                op,
                args,
                signed,
                width,
            } => self.result(op, args, at, *width, *signed),
            _ => Term::Logic,
        }
    }

    /// Bit `at` of the result of an operator.
    fn result(&mut self, op: &str, args: &[NodeRef], at: u32, width: u32, signed: bool) -> Term {
        match (op, args) {
            ("{}", _) => {
                let mut low = 0u32;
                for a in args.iter().rev() {
                    let Some(w) = a.width() else {
                        return Term::Logic;
                    };
                    if at - low < w {
                        return self.of(a, at - low);
                    }
                    low = low.saturating_add(w);
                }
                Term::Const(false)
            }
            ("~", [a]) => self.operand(a, at, signed).not(),
            ("!", [a]) => self.truth(a).not(),
            ("+", [a]) => self.operand(a, at, signed),
            ("$signed" | "$unsigned", [a]) => self.of(a, at),
            ("|", [a]) => self.truth(a),
            ("&", [a]) => all(a.width().unwrap_or(u32::MAX), |i| self.of(a, i)),
            ("^", [a]) if a.width() == Some(1) => self.of(a, 0),
            (_, [a]) if is_replication(op) => match a.width() {
                Some(w) if w > 0 => self.of(a, at % w),
                _ => Term::Logic,
            },
            ("&", [a, b]) => {
                let a = self.operand(a, at, signed);
                a.and(self.operand(b, at, signed))
            }
            ("|", [a, b]) => {
                let a = self.operand(a, at, signed);
                a.not().and(self.operand(b, at, signed).not()).not()
            }
            ("^", [a, b]) => {
                let a = self.operand(a, at, signed);
                a.xor(self.operand(b, at, signed))
            }
            ("~^", [a, b]) => {
                let a = self.operand(a, at, signed);
                a.xor(self.operand(b, at, signed)).not()
            }
            ("&&", [a, b]) => self.truth(a).and(self.truth(b)),
            ("||", [a, b]) => self.truth(a).not().and(self.truth(b).not()).not(),
            ("<<" | "<<<" | ">>" | ">>>", [a, by]) => {
                let Node::Const(by) = &**by else {
                    return Term::Logic;
                };
                let by = by.to_u64().unwrap_or(u64::MAX);
                let by = u32::try_from(by).unwrap_or(u32::MAX);
                let end = width.max(a.width().unwrap_or(0));
                let from = match op.starts_with('<') {
                    true => at.checked_sub(by),
                    false => at.checked_add(by).filter(|from| *from < end),
                };
                match from {
                    Some(from) => self.operand(a, from, signed),
                    None if op == ">>>" && signed => self.operand(a, end.saturating_sub(1), true),
                    None => Term::Const(false),
                }
            }
            ("==", [a, b]) => self.equal(a, b, signed),
            ("!=", [a, b]) => self.equal(a, b, signed).not(),
            _ => Term::Logic,
        }
    }
}

/// Where a bit comes from, past everything that only passes it on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// A constant, as the bit that was asked for has it.
    Const(bool),
    /// A top-level input.
    Input,
    /// A register or a memory: its driver.
    State(usize),
    /// A latch: its driver.
    Latch(usize),
    /// An operator, a black box or several drivers.
    Logic,
    /// Nothing drives it.
    Open,
}

/// The first bit on the way from a bit to where it is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Root {
    pub signal: SignalId,
    pub bit: u32,
    /// Whether the bit that was asked for is the inverse of this one.
    pub inverted: bool,
    pub end: End,
}

impl Dataflow {
    /// Follows a bit through plain copies and inverters.
    pub(crate) fn root(&self, mut signal: SignalId, mut bit: u32) -> Root {
        let mut inverted = false;
        for _ in 0..=self.drivers.len() {
            let at = |end: End| Root {
                signal,
                bit,
                inverted,
                end,
            };
            let mut drivers = self.drivers_in(signal, bit, bit.saturating_add(1));
            let Some((i, d, ..)) = drivers.next() else {
                return at(End::Open);
            };
            if drivers.next().is_some() || matches!(d.origin, Origin::Cell { .. }) {
                return at(match is_state(d) {
                    true => End::State(i),
                    false => End::Logic,
                });
            }
            if d.origin == Origin::External && !matches!(*d.value, Node::Const(_)) {
                return at(End::Input);
            }
            if is_state(d) {
                return at(End::State(i));
            }
            if d.kind == DriverKind::Latch {
                return at(End::Latch(i));
            }
            match bit_of(&d.value, bit - d.lsb) {
                Term::Const(b) => return at(End::Const(b != inverted)),
                Term::Logic => return at(End::Logic),
                Term::Copy {
                    signal: s,
                    bit: b,
                    inverted: not,
                } => (signal, bit, inverted) = (s, b, inverted != not),
            }
        }
        // A loop of copies.
        Root {
            signal,
            bit,
            inverted,
            end: End::Logic,
        }
    }
}
