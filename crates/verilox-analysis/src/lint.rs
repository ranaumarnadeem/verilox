// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use verilox_const::{Bit, LogicVec};
use verilox_diag::{Code, Diagnostic};
use verilox_elab::internal::logic_text;
use verilox_elab::ir::{CaseItem, CaseKind, Edge, ExprKind, Process, ProcessKind, Stmt};
use verilox_elab::{Base, Design, SignalId};
use verilox_span::Span;

use crate::clock::Clock;
use crate::node::Node;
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
    /// Where it assigns with `=`.
    blocking: BTreeMap<SignalId, Span>,
    assigned: Vec<SignalId>,
    read: BTreeSet<SignalId>,
}

impl Clocked {
    pub fn new<'a>(
        clock: Clock,
        body: &Stmt,
        assigned: Vec<SignalId>,
        values: impl Iterator<Item = &'a Node>,
    ) -> Clocked {
        let mut blocking = BTreeMap::new();
        blocking_targets(body, &mut blocking);
        Clocked {
            clock,
            blocking,
            assigned,
            read: values.flat_map(Node::signals).collect(),
        }
    }
}

fn blocking_targets(s: &Stmt, out: &mut BTreeMap<SignalId, Span>) {
    match s {
        Stmt::Assign {
            lhs,
            blocking: true,
            span,
            ..
        } => {
            for e in lhs {
                let target = match &e.kind {
                    ExprKind::Signal { signal, .. } | ExprKind::Dynamic { signal, .. } => *signal,
                    _ => continue,
                };
                out.entry(target).or_insert(*span);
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
                items,
                default,
                kind,
                ..
            } => {
                self.covered_items(items, *kind);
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
    fn covered_items(&mut self, items: &[CaseItem], kind: CaseKind) {
        const PATTERNS: usize = 256;
        let wild = |b: Bit| match kind {
            CaseKind::Case => false,
            CaseKind::Casez => b == Bit::Z,
            _ => matches!(b, Bit::X | Bit::Z),
        };
        let bits = |v: &LogicVec| (0..v.width()).map(|i| v.get(i)).collect::<Vec<Bit>>();
        let mut exact: HashSet<&LogicVec> = HashSet::new();
        let mut patterns: Vec<Vec<Bit>> = Vec::new();
        for label in items.iter().flat_map(|i| &i.labels) {
            let ExprKind::Const(v) = &label.kind else {
                continue;
            };
            let own = bits(v);
            let covers = |p: &Vec<Bit>| {
                let mut pairs = p.iter().zip(&own);
                p.len() == own.len() && pairs.all(|(p, b)| wild(*p) || p == b)
            };
            if exact.contains(v) || patterns.iter().any(covers) {
                self.cases.entry(label.span).or_insert_with(|| {
                    let message = format!("an earlier case item covers '{}'", logic_text(v));
                    Diagnostic::new(Code::CaseCovered, label.span, message)
                });
            } else if own.iter().any(|b| wild(*b)) && patterns.len() < PATTERNS {
                patterns.push(own);
            }
            exact.insert(v);
        }
    }

    /// Records what an `always` block with a list of signals reads outside
    /// the list; `values` are what it assigns and what that depends on.
    pub fn sensitivity<'a>(
        &mut self,
        design: &Design,
        p: &Process,
        listed: &[SignalBits],
        assigned: &[SignalId],
        values: impl Iterator<Item = &'a Node>,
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
        let mut list: BTreeMap<SignalId, Ranges> = BTreeMap::new();
        for b in listed {
            list.entry(b.signal).or_default().add(b.lsb, b.end());
        }
        let mut missing: BTreeMap<SignalId, Ranges> = BTreeMap::new();
        for v in values {
            v.visit(&mut |n| {
                let bits = match n {
                    Node::Signal { signal, lsb, width } => SignalBits::new(*signal, *lsb, *width),
                    Node::Dynamic { signal, .. } => SignalBits::all(*signal),
                    _ => return,
                };
                if assigned.contains(&bits.signal) {
                    return;
                }
                let nothing = Ranges::default();
                let has = list.get(&bits.signal).unwrap_or(&nothing);
                for (low, end) in has.missing(bits.lsb, bits.end()) {
                    missing.entry(bits.signal).or_default().add(low, end);
                }
            });
        }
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
            for s in reader.read.iter().filter(|s| !reader.assigned.contains(s)) {
                let writers = writers.get(s).into_iter().flatten();
                for w in writers.filter(|w| w.clock == reader.clock) {
                    let Some(signal) = design[s.instance()].signals.get(s.index()) else {
                        continue;
                    };
                    let span = w.blocking[s];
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

    /// The findings; `changes` says whether a signal ever does.
    pub fn finish(
        self,
        design: &Design,
        changes: impl Fn(SignalId) -> bool,
    ) -> impl Iterator<Item = Diagnostic> {
        let found = self.cases.into_values().chain(self.races.into_values());
        let mut out: Vec<Diagnostic> = found.collect();
        for (span, missing) in self.lists {
            let missing = missing.into_iter().filter(|b| changes(b.signal));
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
