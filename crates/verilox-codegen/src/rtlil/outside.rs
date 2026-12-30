// SPDX-License-Identifier: Apache-2.0
//! Signals that an instance names up or across the hierarchy.

use std::collections::HashMap;

use verilox_elab::internal::same_contents;
use verilox_elab::ir::{Expr, ExprKind};
use verilox_elab::{Design, InstanceId, InstanceKind, SignalId};

use super::shared::{can_start, started};
use super::stmt_exprs;

/// The signals of other instances, without interfaces, that the processes,
/// functions and connections in `reader` name, in the order they do.
pub fn outside(design: &Design, reader: InstanceId) -> Vec<SignalId> {
    let inst = &design[reader];
    let mut found = Vec::new();
    let mut note = |e: &Expr| {
        if let ExprKind::Signal { signal, .. } | ExprKind::Dynamic { signal, .. } = e.kind {
            let at = signal.instance();
            if at != reader && design[at].kind != InstanceKind::Interface {
                found.push(signal);
            }
        }
    };
    for p in &inst.processes {
        for event in &p.events {
            event.expr.visit(&mut note);
        }
        stmt_exprs(&p.body, &mut note);
    }
    for f in &inst.functions {
        stmt_exprs(&f.body, &mut note);
    }
    for &child in &inst.children {
        let connections = design[child].connections.iter();
        connections
            .filter_map(|c| c.expr.as_ref())
            .for_each(|e| e.visit(&mut note));
    }
    found
}

/// An instance and the ones above it, innermost first.
pub fn above(design: &Design, id: InstanceId) -> impl Iterator<Item = InstanceId> + '_ {
    std::iter::successors(Some(id), |&i| design[i].parent)
}

/// The equal instances of the one with an `initial` procedure, the number of
/// that, the way from it to a signal, and the number of the signal.
type Start<'a> = (InstanceId, usize, Option<&'a str>, usize);

/// For each instance the one whose RTLIL module stands for it. Those have the
/// same contents, and the same signal above them or the same place in them
/// wherever something inside names a signal up or across the hierarchy.
pub fn same_modules(design: &Design) -> Vec<InstanceId> {
    let same = same_contents(design, true);
    if !design.expanded {
        return same;
    }
    let mut names: HashMap<InstanceId, Vec<(InstanceId, SignalId)>> = HashMap::new();
    for (reader, _) in design.instances() {
        for s in outside(design, reader) {
            if above(design, s.instance()).all(|i| i != reader) {
                let around = above(design, reader);
                around.for_each(|i| names.entry(i).or_default().push((reader, s)));
            }
        }
    }
    // A module whose signals start with values from above is one of its own.
    let mut starts: HashMap<InstanceId, Vec<Start>> = HashMap::new();
    for ((id, inst), &group) in design.instances().zip(&same) {
        for (k, p) in inst.processes.iter().enumerate() {
            let signals = started(design, id, p);
            if !can_start(design, id, &signals) {
                continue;
            }
            for s in signals {
                for i in above(design, s.instance()).take_while(|&i| i != id) {
                    let way = design[s.instance()].path.strip_prefix(inst.path.as_str());
                    let start = (group, k, way, s.index());
                    starts.entry(i).or_default().push(start);
                }
            }
        }
    }
    let mut firsts = HashMap::new();
    let mut out = Vec::new();
    for ((id, inst), first) in design.instances().zip(same) {
        let names = names.get(&id).map_or(&[][..], Vec::as_slice);
        let inside = |i: InstanceId| design[i].path.strip_prefix(inst.path.as_str());
        let key = names.iter().map(|&(reader, s)| {
            let at = s.instance();
            let place = match above(design, at).any(|i| i == id) {
                true => (inside(at), None),
                false => (None, Some(at)),
            };
            (inside(reader), place, s.index())
        });
        let key: Vec<_> = key.collect();
        let starts = starts.remove(&id).unwrap_or_default();
        out.push(*firsts.entry((first, key, starts)).or_insert(id));
    }
    out
}
