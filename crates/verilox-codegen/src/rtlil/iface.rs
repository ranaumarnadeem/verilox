// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, HashMap};

use verilox_elab::internal::{port_interface, port_modport};
use verilox_elab::ir::{Expr, ExprKind, Stmt};
use verilox_elab::{Design, Direction, Instance, InstanceId, InstanceKind, SignalId};

use super::{stmt_exprs, total_width};

/// A signal of the interface bound to an interface port, as a port of the
/// module: `\b.data`. It is an output when the module or one below it
/// drives the signal.
#[derive(Clone)]
pub(super) struct IfacePort {
    pub port: String,
    pub member: usize,
    pub name: String,
    pub width: u32,
    pub output: bool,
}

/// The interface ports of each specialization. The module that instantiates
/// an interface holds its signals as wires and its processes; the modules it
/// is passed to read and drive those wires through ports.
#[derive(Default)]
pub(super) struct Ifaces {
    ports: HashMap<String, Vec<IfacePort>>,
}

impl Ifaces {
    pub fn collect(
        design: &Design,
        names: &HashMap<InstanceId, String>,
        reps: &[InstanceId],
    ) -> Ifaces {
        let mut rep_of: HashMap<&str, InstanceId> = HashMap::new();
        for &r in reps {
            if let Some(n) = names.get(&r) {
                rep_of.insert(n, r);
            }
        }
        let mut out = Ifaces::default();
        for &r in reps {
            if let Some(n) = names.get(&r) {
                out.of_spec(design, names, &rep_of, n);
            }
        }
        out
    }

    pub fn ports(&self, spec: &str) -> &[IfacePort] {
        self.ports.get(spec).map_or(&[], Vec::as_slice)
    }

    fn of_spec(
        &mut self,
        design: &Design,
        names: &HashMap<InstanceId, String>,
        rep_of: &HashMap<&str, InstanceId>,
        spec: &str,
    ) -> Vec<IfacePort> {
        if let Some(p) = self.ports.get(spec) {
            return p.clone();
        }
        // A cycle cannot occur in an elaborated hierarchy; the empty entry
        // only guards against one.
        self.ports.insert(spec.to_string(), Vec::new());
        let Some(&rep) = rep_of.get(spec) else {
            return Vec::new();
        };
        let inst = &design[rep];
        let mut found: BTreeMap<(String, usize), bool> = BTreeMap::new();
        // Every member of the modport is a port, as yosys-slang has it; with
        // no modport, every signal of the interface.
        for port in inst
            .ports
            .iter()
            .filter(|p| p.direction == Direction::Interface)
        {
            let Some(bound) = port_interface(inst, &port.name) else {
                continue;
            };
            let iface = &design[bound];
            let modport = port_modport(inst, &port.name)
                .and_then(|m| iface.modports.iter().find(|x| x.name == m));
            match modport {
                Some(m) => {
                    for (member, dir) in &m.members {
                        if let Some(k) = iface.signals.iter().position(|s| &s.name == member) {
                            let out = matches!(dir, Direction::Out | Direction::InOut);
                            *found.entry((port.name.clone(), k)).or_default() |= out;
                        }
                    }
                }
                None => {
                    for k in 0..iface.signals.len() {
                        found.entry((port.name.clone(), k)).or_default();
                    }
                }
            }
        }
        let note = |sig: SignalId, write: bool, found: &mut BTreeMap<(String, usize), bool>| {
            let owner = &design[sig.instance()];
            if owner.kind != InstanceKind::Interface || owner.parent == Some(rep) {
                return;
            }
            if let Some(port) = bound_port(inst, sig.instance()) {
                *found.entry((port, sig.index())).or_default() |= write;
            }
        };
        let mut uses = Vec::new();
        for p in &inst.processes {
            for ev in &p.events {
                ev.expr.visit(&mut |e| reads(e, &mut uses));
            }
            statement_uses(&p.body, &mut uses);
        }
        for f in &inst.functions {
            statement_uses(&f.body, &mut uses);
        }
        for &c in &inst.children {
            let child = &design[c];
            for conn in &child.connections {
                let Some(e) = &conn.expr else { continue };
                let out = child
                    .port(&conn.port)
                    .is_some_and(|p| matches!(p.direction, Direction::Out | Direction::InOut));
                e.visit(&mut |x| {
                    if let Some(s) = root_signal(x) {
                        uses.push((s, out));
                    }
                });
            }
        }
        // A call of an interface function reads what the function reads.
        let mut calls = Vec::new();
        for p in &inst.processes {
            stmt_exprs(&p.body, &mut |e| {
                if let ExprKind::Call(name, _) = &e.kind {
                    calls.push(name.clone());
                }
            });
        }
        for name in calls {
            let Some((port, func)) = name.rsplit_once('.') else {
                continue;
            };
            if let Some(bound) = port_interface(inst, port) {
                function_reads(design, bound, func, &mut uses);
            }
        }
        for (sig, write) in uses {
            note(sig, write, &mut found);
        }
        for &c in &inst.children {
            let child = &design[c];
            if matches!(child.kind, InstanceKind::Interface | InstanceKind::Blackbox) {
                continue;
            }
            let Some(cspec) = names.get(&c) else { continue };
            for ip in self.of_spec(design, names, rep_of, cspec) {
                let Some(bound) = port_interface(child, &ip.port) else {
                    continue;
                };
                if design[bound].parent == Some(rep) {
                    continue;
                }
                if let Some(port) = bound_port(inst, bound) {
                    *found.entry((port, ip.member)).or_default() |= ip.output;
                }
            }
        }
        let ports: Vec<IfacePort> = found
            .into_iter()
            .filter_map(|((port, member), output)| {
                let bound = port_interface(inst, &port)?;
                let s = design[bound].signals.get(member)?;
                Some(IfacePort {
                    name: format!("{port}.{}", s.name),
                    port,
                    member,
                    width: total_width(s),
                    output,
                })
            })
            .collect();
        self.ports.insert(spec.to_string(), ports.clone());
        ports
    }
}

/// Signals of interface `iface` that its function `func` reads, with the
/// functions it calls.
fn function_reads(design: &Design, iface: InstanceId, func: &str, out: &mut Vec<(SignalId, bool)>) {
    let owner = &design[iface];
    let mut todo = vec![func.to_string()];
    let mut seen = Vec::new();
    while let Some(name) = todo.pop() {
        if seen.contains(&name) {
            continue;
        }
        let Some(f) = owner.functions.iter().find(|f| f.name == name) else {
            continue;
        };
        stmt_exprs(&f.body, &mut |e| match &e.kind {
            ExprKind::Call(n, _) => todo.push(n.clone()),
            _ => reads(e, out),
        });
        seen.push(name);
    }
}

/// The interface port of `inst` bound to interface instance `iface`.
fn bound_port(inst: &Instance, iface: InstanceId) -> Option<String> {
    inst.ports
        .iter()
        .filter(|p| p.direction == Direction::Interface)
        .find(|p| port_interface(inst, &p.name) == Some(iface))
        .map(|p| p.name.clone())
}

fn root_signal(e: &Expr) -> Option<SignalId> {
    match &e.kind {
        ExprKind::Signal { signal, .. } | ExprKind::Dynamic { signal, .. } => Some(*signal),
        _ => None,
    }
}

fn reads(e: &Expr, out: &mut Vec<(SignalId, bool)>) {
    if let Some(s) = root_signal(e) {
        out.push((s, false));
    }
}

/// Signals `s` reads, and those it assigns, marked as writes.
fn statement_uses(s: &Stmt, out: &mut Vec<(SignalId, bool)>) {
    stmt_exprs(s, &mut |e| reads(e, out));
    lvalues(s, out);
}

fn lvalues(s: &Stmt, out: &mut Vec<(SignalId, bool)>) {
    match s {
        Stmt::Assign { lhs, .. } => {
            for e in lhs {
                e.visit(&mut |x| {
                    if let Some(sig) = root_signal(x) {
                        out.push((sig, true));
                    }
                });
            }
        }
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            lvalues(then_branch, out);
            if let Some(e) = else_branch {
                lvalues(e, out);
            }
        }
        Stmt::Case { items, default, .. } => {
            for i in items {
                lvalues(&i.body, out);
            }
            if let Some(d) = default {
                lvalues(d, out);
            }
        }
        Stmt::Block(v) => v.iter().for_each(|s| lvalues(s, out)),
        Stmt::Loop { body, .. } => lvalues(body, out),
        _ => {}
    }
}
