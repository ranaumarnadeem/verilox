// SPDX-License-Identifier: Apache-2.0
use verilox_const::Bit;
use verilox_elab::SignalId;

use crate::cone::is_state;
use crate::dataflow::{Dataflow, DriverKind, Origin};
use crate::node::{is_replication, Node};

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

/// Bit `at` of an operand of an operator that extends it.
fn operand(n: &Node, at: u32, signed: bool) -> Term {
    match n.width() {
        Some(w) if at < w => bit_of(n, at),
        Some(w) if signed && w > 0 => bit_of(n, w - 1),
        Some(_) => Term::Const(false),
        None => Term::Logic,
    }
}

/// Values with more bits are not looked at bit by bit.
const BITS: u32 = 64;

/// Whether bits `0..width` all hold what `bit` asks for.
fn all(width: u32, bit: impl Fn(u32) -> Term) -> Term {
    if width > BITS {
        return Term::Logic;
    }
    (0..width).map(bit).fold(Term::Const(true), Term::and)
}

/// Whether any bit of a condition is 1.
fn truth(n: &Node) -> Term {
    let width = n.width().unwrap_or(u32::MAX);
    all(width, |i| bit_of(n, i).not()).not()
}

/// Bit `at` of a value.
pub(crate) fn bit_of(n: &Node, at: u32) -> Term {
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
        Node::Slice { base, lsb, .. } => bit_of(base, lsb.saturating_add(at)),
        Node::Mux {
            cond,
            then_value,
            else_value,
            ..
        } => match (bit_of(then_value, at), bit_of(else_value, at)) {
            (a, b) if a == b => a,
            (Term::Const(a), Term::Const(_)) => truth(cond).xor(Term::Const(!a)),
            _ => Term::Logic,
        },
        Node::Op {
            op,
            args,
            signed,
            width,
        } => {
            let equal = |a: &Node, b: &Node| {
                let width = a.width().max(b.width()).unwrap_or(u32::MAX);
                all(width, |i| {
                    operand(a, i, *signed).xor(operand(b, i, *signed)).not()
                })
            };
            match (op.as_str(), args.as_slice()) {
                ("{}", _) => {
                    let mut low = 0u32;
                    for a in args.iter().rev() {
                        let Some(w) = a.width() else {
                            return Term::Logic;
                        };
                        if at - low < w {
                            return bit_of(a, at - low);
                        }
                        low = low.saturating_add(w);
                    }
                    Term::Const(false)
                }
                ("~", [a]) => operand(a, at, *signed).not(),
                ("!", [a]) => truth(a).not(),
                ("+", [a]) => operand(a, at, *signed),
                ("$signed" | "$unsigned", [a]) => bit_of(a, at),
                ("|", [a]) => truth(a),
                ("&", [a]) => all(a.width().unwrap_or(u32::MAX), |i| bit_of(a, i)),
                ("^", [a]) if a.width() == Some(1) => bit_of(a, 0),
                (_, [a]) if is_replication(op) => match a.width() {
                    Some(w) if w > 0 => bit_of(a, at % w),
                    _ => Term::Logic,
                },
                ("&", [a, b]) => operand(a, at, *signed).and(operand(b, at, *signed)),
                ("|", [a, b]) => {
                    let (a, b) = (operand(a, at, *signed), operand(b, at, *signed));
                    a.not().and(b.not()).not()
                }
                ("^", [a, b]) => operand(a, at, *signed).xor(operand(b, at, *signed)),
                ("~^", [a, b]) => operand(a, at, *signed).xor(operand(b, at, *signed)).not(),
                ("&&", [a, b]) => truth(a).and(truth(b)),
                ("||", [a, b]) => truth(a).not().and(truth(b).not()).not(),
                ("<<" | "<<<" | ">>" | ">>>", [a, Node::Const(by)]) => {
                    let by = by.to_u64().unwrap_or(u64::MAX);
                    let by = u32::try_from(by).unwrap_or(u32::MAX);
                    let end = (*width).max(a.width().unwrap_or(0));
                    let from = match op.starts_with('<') {
                        true => at.checked_sub(by),
                        false => at.checked_add(by).filter(|from| *from < end),
                    };
                    match from {
                        Some(from) => operand(a, from, *signed),
                        None if op == ">>>" && *signed => operand(a, end.saturating_sub(1), true),
                        None => Term::Const(false),
                    }
                }
                ("==", [a, b]) => equal(a, b),
                ("!=", [a, b]) => equal(a, b).not(),
                _ => Term::Logic,
            }
        }
        _ => Term::Logic,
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
            if d.origin == Origin::External && !matches!(d.value, Node::Const(_)) {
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
