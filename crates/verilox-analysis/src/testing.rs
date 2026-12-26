// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeSet, HashMap, HashSet};

use verilox_elab::SignalId;

use crate::cone::{is_state, Front};
use crate::dataflow::{Dataflow, DriverKind};
use crate::follow::{bit_of, End, Term};
use crate::node::{Node, NodeRef};
use crate::select::SignalBits;

/// What keeps a scan test from controlling a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum TestIssueKind {
    /// The clock passes through logic or a latch.
    GatedClock,
    /// A register makes the clock.
    DerivedClock,
    /// The clock never changes, or nothing drives it.
    ConstantClock,
    /// The asynchronous reset depends on registers, latches or memories.
    DerivedReset,
    /// The asynchronous reset always holds.
    ActiveReset,
}

impl TestIssueKind {
    /// `gated clock`, `derived clock`, `constant clock`, `derived reset` or
    /// `active reset`.
    pub fn as_str(self) -> &'static str {
        match self {
            TestIssueKind::GatedClock => "gated clock",
            TestIssueKind::DerivedClock => "derived clock",
            TestIssueKind::ConstantClock => "constant clock",
            TestIssueKind::DerivedReset => "derived reset",
            TestIssueKind::ActiveReset => "active reset",
        }
    }
}

/// Registers that a scan test cannot control, for one reason.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct TestIssue {
    /// The reason.
    pub kind: TestIssueKind,
    /// The clock, or the condition of the reset, where it is made.
    pub source: NodeRef,
    /// Indexes in [`Dataflow::registers`].
    pub registers: Vec<usize>,
}

/// Registers through which a bit gets to a scan output.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ScanChain {
    /// The top-level input it starts at, or the bit where it breaks: one
    /// that is no plain copy of another bit.
    pub start: SignalBits,
    /// Whether it starts at a top-level input.
    pub complete: bool,
    /// Bits of registers and latches, from the first one after the start to
    /// the one before the scan output.
    pub bits: Vec<SignalBits>,
}

/// Why a register is not controlled, and where that is made.
type Reason = (TestIssueKind, NodeRef);
/// Most of it, for looking up equal ones.
type Key = (TestIssueKind, Option<(SignalId, u32)>);

fn one_bit(signal: SignalId, lsb: u32) -> NodeRef {
    let width = 1;
    Node::Signal { signal, lsb, width }.into()
}

impl Dataflow {
    /// Clocks and asynchronous resets that top-level inputs do not control
    /// directly, with the registers they reach. Apply
    /// [`Dataflow::with_constants`] first to see the design in test mode.
    pub fn test_issues(&self) -> Vec<TestIssue> {
        self.roomy(|| self.issues())
    }

    fn issues(&self) -> Vec<TestIssue> {
        let mut clocks: HashMap<(SignalId, u32), Option<Reason>> = HashMap::new();
        let mut groups: Vec<TestIssue> = Vec::new();
        let mut known: HashMap<Key, Vec<usize>> = HashMap::new();
        let mut add = |(kind, source): Reason, register: usize| {
            let bit = match &*source {
                Node::Signal { signal, lsb, .. } => Some((*signal, *lsb)),
                _ => None,
            };
            let known = known.entry((kind, bit)).or_default();
            match known.iter().find(|i| groups[**i].source == source) {
                Some(&i) => groups[i].registers.push(register),
                None => {
                    known.push(groups.len());
                    groups.push(TestIssue {
                        kind,
                        source,
                        registers: vec![register],
                    });
                }
            }
        };
        for (i, r) in self.registers.iter().enumerate() {
            if let Some(clock) = &r.clock {
                let reason = match clock.signal() {
                    Some(bit) => clocks
                        .entry(bit)
                        .or_insert_with(|| self.clock_issue(&clock.value))
                        .clone(),
                    None => self.clock_issue(&clock.value),
                };
                if let Some(reason) = reason {
                    add(reason, i);
                }
            }
            for reset in r.async_resets() {
                if let Some(reason) = self.reset_issue(&reset.when) {
                    add(reason, i);
                }
            }
        }
        groups.sort_by_key(|g| g.kind);
        groups
    }

    fn clock_issue(&self, clock: &NodeRef) -> Option<Reason> {
        let (signal, bit) = match bit_of(clock, 0) {
            Term::Const(_) => return Some((TestIssueKind::ConstantClock, clock.clone())),
            Term::Logic => return Some((TestIssueKind::GatedClock, clock.clone())),
            Term::Copy { signal, bit, .. } => (signal, bit),
        };
        let root = self.root(signal, bit);
        let kind = match root.end {
            End::Input => return None,
            End::State(_) => TestIssueKind::DerivedClock,
            End::Logic | End::Latch(_) => TestIssueKind::GatedClock,
            End::Const(_) | End::Open => TestIssueKind::ConstantClock,
        };
        Some((kind, one_bit(root.signal, root.bit)))
    }

    fn reset_issue(&self, when: &NodeRef) -> Option<Reason> {
        let source = match bit_of(when, 0) {
            Term::Const(true) => return Some((TestIssueKind::ActiveReset, when.clone())),
            Term::Const(false) => return None,
            Term::Logic => when.clone(),
            Term::Copy {
                signal,
                bit,
                inverted,
            } => {
                let root = self.root(signal, bit);
                match root.end {
                    End::Const(b) if b != inverted => {
                        return Some((TestIssueKind::ActiveReset, when.clone()));
                    }
                    End::Const(_) | End::Input => return None,
                    _ => one_bit(root.signal, root.bit),
                }
            }
        };
        let mut front = Front::default();
        self.read_by(when, (0, 1), &mut front);
        self.ends(&mut front, &BTreeSet::new());
        let held = front.seen.iter().any(|(s, bits)| {
            bits.iter().any(|(low, end)| {
                let mut drivers = self.drivers_in(*s, low, end);
                drivers.any(|(_, d, ..)| is_state(d) || d.kind == DriverKind::Latch)
            })
        });
        held.then_some((TestIssueKind::DerivedReset, source))
    }

    /// Follows a scan chain back from its output, through registers and
    /// latches that load a plain copy of one bit whenever they load. Apply
    /// [`Dataflow::with_constants`] with the scan enable active first.
    pub fn scan_chain(&self, output: SignalBits) -> ScanChain {
        self.roomy(|| self.chain(output))
    }

    fn chain(&self, output: SignalBits) -> ScanChain {
        let register: HashMap<usize, &NodeRef> = self
            .registers
            .iter()
            .filter(|r| r.enables.is_empty() && r.sync_reset.is_none())
            .map(|r| (r.driver, &r.next))
            .collect();
        let mut bits = Vec::new();
        let mut seen = HashSet::new();
        let (mut signal, mut bit) = (output.signal, output.lsb);
        let complete = loop {
            let root = self.root(signal, bit);
            (signal, bit) = (root.signal, root.bit);
            let (driver, next) = match root.end {
                End::Input => break true,
                End::State(i) => match register.get(&i) {
                    Some(next) => (i, *next),
                    None => break false,
                },
                End::Latch(i) => match &*self.drivers[i].value {
                    Node::Mux {
                        then_value,
                        else_value,
                        ..
                    } if **else_value == Node::Hold => (i, then_value),
                    Node::Mux {
                        then_value,
                        else_value,
                        ..
                    } if **then_value == Node::Hold => (i, else_value),
                    _ => break false,
                },
                _ => break false,
            };
            let at = bit - self.drivers[driver].lsb;
            let Term::Copy {
                signal: s, bit: b, ..
            } = bit_of(next, at)
            else {
                break false;
            };
            if !seen.insert((signal, bit)) {
                break false;
            }
            bits.push(SignalBits::new(signal, bit, 1));
            (signal, bit) = (s, b);
        };
        bits.reverse();
        ScanChain {
            start: SignalBits::new(signal, bit, 1),
            complete,
            bits,
        }
    }
}
