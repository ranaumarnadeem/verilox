// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, HashMap, HashSet};

use verilox_const::{Bit, LogicVec};
use verilox_diag::{Code, Diagnostic};
use verilox_elab::internal::logic_text;
use verilox_elab::ir::{CaseItem, CaseKind, Edge, Expr, ExprKind, Process, ProcessKind, Stmt};
use verilox_elab::{Base, Design, SignalId};
use verilox_span::Span;

use crate::clock::Clock;
use crate::dataflow::total_width;
use crate::node::{Node, NodeRef};
use crate::ranges::Ranges;
use crate::select::{write_select, SignalBits};

/// Findings about processes, by location: every instance of a module has
/// the same ones.
#[derive(Default)]
pub(crate) struct Lint {
    cases: BTreeMap<Span, Diagnostic>,
    lists: BTreeMap<Span, Vec<SignalBits>>,
    races: BTreeMap<Span, Diagnostic>,
}

/// An edge-triggered process.
pub(crate) struct Clocked {
    pub clock: Clock,
    /// The bits it assigns with `=`, and where.
    blocking: BTreeMap<SignalId, Vec<(SignalBits, Span)>>,
    /// The bits it reads that it does not assign.
    read: BTreeMap<SignalId, Ranges>,
}

impl Clocked {
    pub fn new<'a>(
        clock: Clock,
        body: &Stmt,
        assigned: &[SignalBits],
        values: impl Iterator<Item = &'a NodeRef>,
    ) -> Clocked {
        let mut blocking = BTreeMap::new();
        blocking_targets(body, &mut blocking);
        let own = by_signal(assigned);
        let mut read = BTreeMap::new();
        read_outside(values, &[&own], |bits| bits, &mut read);
        Clocked {
            clock,
            blocking,
            read,
        }
    }
}

fn by_signal(bits: &[SignalBits]) -> BTreeMap<SignalId, Ranges> {
    let mut out: BTreeMap<SignalId, Ranges> = BTreeMap::new();
    for b in bits {
        out.entry(b.signal).or_default().add(b.lsb, b.end());
    }
    out
}

/// Adds the bits that `values` read and that are in none of `known` to
/// `out`; `inside` cuts them to the size of the signal.
fn read_outside<'a>(
    values: impl Iterator<Item = &'a NodeRef>,
    known: &[&BTreeMap<SignalId, Ranges>],
    inside: impl Fn(SignalBits) -> SignalBits,
    out: &mut BTreeMap<SignalId, Ranges>,
) {
    for v in values {
        v.visit_parts(&mut |n| {
            let bits = inside(match n {
                Node::Signal { signal, lsb, width } => SignalBits::new(*signal, *lsb, *width),
                Node::Dynamic { signal, .. } => SignalBits::all(*signal),
                _ => return,
            });
            let mut open = vec![(bits.lsb, bits.end())];
            for known in known.iter().filter_map(|k| k.get(&bits.signal)) {
                let left = open.iter().flat_map(|(a, b)| known.missing(*a, *b));
                open = left.collect();
            }
            if !open.is_empty() {
                let out = out.entry(bits.signal).or_default();
                open.iter().for_each(|(a, b)| out.add(*a, *b));
            }
        });
    }
}

/// The bits of a signal that an assignment to `e` can change.
fn target(e: &Expr) -> Option<SignalBits> {
    match &e.kind {
        ExprKind::Signal { signal, lsb, .. } => Some(SignalBits::new(*signal, *lsb, e.width)),
        ExprKind::Dynamic { signal, .. } => Some(SignalBits::all(*signal)),
        ExprKind::Slice { base, .. } | ExprKind::Select { base, .. } => target(base),
        _ => None,
    }
}

fn blocking_targets(s: &Stmt, out: &mut BTreeMap<SignalId, Vec<(SignalBits, Span)>>) {
    match s {
        Stmt::Assign {
            lhs,
            blocking: true,
            span,
            ..
        } => {
            for bits in lhs.iter().filter_map(target) {
                out.entry(bits.signal).or_default().push((bits, *span));
            }
        }
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            blocking_targets(then_branch, out);
            else_branch.iter().for_each(|s| blocking_targets(s, out));
        }
        Stmt::Case { items, default, .. } => {
            items.iter().for_each(|i| blocking_targets(&i.body, out));
            default.iter().for_each(|s| blocking_targets(s, out));
        }
        Stmt::Block(v) => v.iter().for_each(|s| blocking_targets(s, out)),
        Stmt::Loop { body, .. } => blocking_targets(body, out),
        _ => {}
    }
}

impl Lint {
    pub fn case_items(&mut self, s: &Stmt) {
        match s {
            Stmt::Case {
                selector,
                items,
                default,
                kind,
                ..
            } => {
                self.covered_items(selector, items, *kind);
                items.iter().for_each(|i| self.case_items(&i.body));
                default.iter().for_each(|s| self.case_items(s));
            }
            Stmt::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.case_items(then_branch);
                else_branch.iter().for_each(|s| self.case_items(s));
            }
            Stmt::Block(v) => v.iter().for_each(|s| self.case_items(s)),
            Stmt::Loop { body, .. } => self.case_items(body),
            _ => {}
        }
    }

    /// LRM 12.5: the first item that matches is the one that runs.
    fn covered_items(&mut self, selector: &Expr, items: &[CaseItem], kind: CaseKind) {
        const PATTERNS: usize = 256;
        let wild = |b: Bit| match kind {
            CaseKind::Case => false,
            CaseKind::Casez => b == Bit::Z,
            _ => matches!(b, Bit::X | Bit::Z),
        };
        // LRM 12.5: the labels and the selector are extended to the widest
        // of them, as signed values when all are signed.
        let labels = items.iter().flat_map(|i| &i.labels);
        let all = || labels.clone().chain([selector]);
        let width = all().map(|e| e.width).max().unwrap_or(0);
        let signed = all().all(|e| e.signed);
        if kind == CaseKind::Inside && !signed && all().any(|e| e.signed && e.width < width) {
            return;
        }
        let mut exact: HashSet<LogicVec> = HashSet::new();
        let mut patterns: Vec<Vec<Bit>> = Vec::new();
        for item in items {
            let mut own = Vec::new();
            for label in &item.labels {
                let ExprKind::Const(v) = &label.kind else {
                    continue;
                };
                let whole = v.clone().with_signed(signed).resize(width);
                let bits: Vec<Bit> = (0..width).map(|i| whole.get(i)).collect();
                let covers = |p: &Vec<Bit>| p.iter().zip(&bits).all(|(p, b)| wild(*p) || p == b);
                if exact.contains(&whole) || patterns.iter().any(covers) {
                    self.cases.entry(label.span).or_insert_with(|| {
                        let message = format!("an earlier case item covers '{}'", logic_text(v));
                        Diagnostic::new(Code::CaseCovered, label.span, message)
                    });
                } else {
                    own.push((whole, bits));
                }
            }
            for (whole, bits) in own {
                if bits.iter().any(|b| wild(*b)) && patterns.len() < PATTERNS {
                    patterns.push(bits);
                }
                exact.insert(whole);
            }
        }
    }

    /// Records what an `always` block with a list of signals reads outside
    /// the list; `values` are what it assigns and what that depends on.
    pub fn sensitivity<'a>(
        &mut self,
        design: &Design,
        p: &Process,
        listed: &[SignalBits],
        assigned: &[SignalBits],
        values: impl Iterator<Item = &'a NodeRef>,
    ) {
        let levels = p.events.iter().all(|e| e.edge == Edge::Any);
        if p.kind != ProcessKind::Always || p.events.is_empty() || !levels {
            return;
        }
        let is_event = |s: SignalId| {
            let ty = design[s.instance()].signals.get(s.index()).map(|s| &s.ty);
            ty.is_none_or(|t| t.base == Base::Other)
        };
        if listed.is_empty() || listed.iter().any(|b| is_event(b.signal)) {
            return;
        }
        let inside = |b: SignalBits| {
            let size = total_width(design, b.signal);
            let lsb = b.lsb.min(size);
            SignalBits::new(b.signal, lsb, b.end().min(size) - lsb)
        };
        let known = [&by_signal(listed), &by_signal(assigned)];
        let mut missing = BTreeMap::new();
        read_outside(values, &known, inside, &mut missing);
        if !missing.is_empty() {
            let bits = missing.iter().flat_map(|(s, r)| {
                let ranges = r.iter();
                ranges.map(|(low, end)| SignalBits::new(*s, low, end - low))
            });
            self.lists.entry(p.span).or_insert_with(|| bits.collect());
        }
    }

    /// LRM 4.7: which of the processes of an instance that wait for the same
    /// edge runs first is not defined, so a value that one assigns at once
    /// may or may not be what another one reads.
    pub fn races(&mut self, design: &Design, processes: &[Clocked]) {
        let mut writers: HashMap<SignalId, Vec<&Clocked>> = HashMap::new();
        for p in processes {
            for s in p.blocking.keys() {
                writers.entry(*s).or_default().push(p);
            }
        }
        for reader in processes {
            for (s, read) in &reader.read {
                let writers = writers.get(s).into_iter().flatten();
                for w in writers.filter(|w| w.clock == reader.clock) {
                    let Some(signal) = design[s.instance()].signals.get(s.index()) else {
                        continue;
                    };
                    let mut targets = w.blocking.get(s).into_iter().flatten();
                    let raced = targets.find(|(b, _)| read.within(b.lsb, b.end()).next().is_some());
                    let Some(&(_, span)) = raced else { continue };
                    self.races.entry(span).or_insert_with(|| {
                        let message = format!(
                            "another block reads '{}' on the clock edge that assigns it with '='",
                            signal.name
                        );
                        Diagnostic::new(Code::Race, span, message)
                    });
                }
            }
        }
    }

    /// The findings; `changes` says whether bits ever do.
    pub fn finish(
        self,
        design: &Design,
        changes: impl Fn(SignalBits) -> bool,
    ) -> impl Iterator<Item = Diagnostic> {
        let found = self.cases.into_values().chain(self.races.into_values());
        let mut out: Vec<Diagnostic> = found.collect();
        for (span, missing) in self.lists {
            let missing = missing.into_iter().filter(|b| changes(*b));
            let names: Vec<String> = missing
                .filter_map(|b| {
                    let s = design[b.signal.instance()].signals.get(b.signal.index())?;
                    let mut name = s.name.clone();
                    write_select(&mut name, &s.ty, b.lsb, b.width);
                    Some(format!("'{name}'"))
                })
                .collect();
            if !names.is_empty() {
                let message = format!("sensitivity list lacks {}", names.join(", "));
                out.push(Diagnostic::new(Code::Sensitivity, span, message));
            }
        }
        out.into_iter()
    }
}
