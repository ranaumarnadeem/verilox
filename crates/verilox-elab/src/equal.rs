// SPDX-License-Identifier: Apache-2.0
use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use verilox_span::internal::on_large_stack;

use crate::internal::around;
use crate::ir::{Connection, Function, Process, SignalId};
use crate::{BoundPort, Design, Instance, InstanceId, InstanceKind};

/// For each instance, in the order of [`Design::instances`], the one that
/// stands for all with the same contents. Equal parameters are not enough: a
/// defparam, a name found above or the interface behind a port can make two
/// instances of a module differ. With `by_signal`, a module names a signal
/// that two ports lead to in one way.
pub fn same_contents(design: &Design, by_signal: bool) -> Vec<InstanceId> {
    on_large_stack(|| {
        let mut above = HashMap::new();
        let mut count = 0;
        // An instance that uses what is above it differs when the instance
        // above does, for any reason: repeated until no group splits.
        loop {
            let mut groups = Groups {
                design,
                by_signal,
                firsts: HashMap::new(),
                of: HashMap::new(),
                above: std::mem::take(&mut above),
                looks_above: Cell::new(false),
            };
            let found = design.instances().map(|(id, _)| groups.of(id)).collect();
            let before = std::mem::replace(&mut count, groups.firsts.values().map(Vec::len).sum());
            if !groups.looks_above.get() || count == before {
                return found;
            }
            above = groups.of;
        }
    })
}

struct Groups<'d> {
    design: &'d Design,
    by_signal: bool,
    firsts: HashMap<String, Vec<InstanceId>>,
    of: HashMap<InstanceId, InstanceId>,
    /// `of` as the round before found it; empty in the first.
    above: HashMap<InstanceId, InstanceId>,
    looks_above: Cell<bool>,
}

/// Where a signal or an interface is, seen from the instance that uses it.
enum Place<'a> {
    Own,
    Below(&'a str),
    /// Behind interface ports, by every path that leads there.
    Ports(&'a [String]),
    /// Above or beside: in what the closest instance above both is equal to,
    /// and the way down from there.
    Elsewhere(Option<InstanceId>, Vec<&'a str>),
}

/// What an instance does, with the signals and interfaces taken out and listed.
struct Behavior {
    processes: Vec<Process>,
    functions: Vec<Function>,
    connections: Vec<Connection>,
    uses: Vec<(InstanceId, usize)>,
    behind: HashMap<InstanceId, Vec<String>>,
}

/// The interfaces that the ports of `inst` lead to, by the path that names
/// them there, such as `b`, `b.c[0]` for one inside it or `b.p` for one bound
/// to its port `p`. One that several paths lead to is there for each.
pub fn interfaces_behind(design: &Design, inst: &Instance) -> Vec<(String, InstanceId)> {
    let mut out: Vec<(String, InstanceId)> = match inst.module {
        None => {
            let ports = inst.interface_ports.iter();
            ports.map(|p| (p.name(), p.interface)).collect()
        }
        // The ports of the module lead to interfaces of its own.
        Some(m) => inst
            .connections
            .iter()
            .filter_map(|c| Some((c, c.interface.as_ref()?)))
            .flat_map(|(c, bound)| {
                let ports = design[m].interface_ports.iter();
                let ports = ports.filter(|p| *p.port == *c.port);
                ports.map(BoundPort::name).zip(bound.instances.clone())
            })
            .collect(),
    };
    let mut seen = HashSet::new();
    let mut next = 0;
    while let Some((path, id)) = out.get(next).cloned() {
        next += 1;
        if !seen.insert(id) {
            continue;
        }
        let at = &design[id];
        let ports = at.interface_ports.iter();
        out.extend(ports.map(|p| (format!("{path}.{}", p.name()), p.interface)));
        let inside = at.children.iter().copied();
        let inside = inside.filter(|c| design[*c].kind == InstanceKind::Interface);
        out.extend(inside.map(|c| (format!("{path}.{}", at.relative(&design[c].path)), c)));
    }
    out
}

impl<'d> Groups<'d> {
    fn of(&mut self, id: InstanceId) -> InstanceId {
        let design = self.design;
        let id = self.written(id);
        if let Some(&first) = self.of.get(&id) {
            return first;
        }
        // Endless recursion leaves an instance of a module inside itself.
        self.of.insert(id, id);
        let inst = &design[id];
        let bound = inst.interface_ports.iter().map(|p| &p.interface);
        for &part in inst.children.iter().chain(bound) {
            self.of(part);
        }
        let key = inst.specialization();
        let firsts = self.firsts.get(&key).cloned().unwrap_or_default();
        let first = firsts.into_iter().find(|&f| self.same(f, id));
        match first {
            Some(first) => _ = self.of.insert(id, first),
            None => self.firsts.entry(key).or_default().push(id),
        }
        first.unwrap_or(id)
    }

    fn same(&mut self, a: InstanceId, b: InstanceId) -> bool {
        let design = self.design;
        let (x, y) = (&design[a], &design[b]);
        x.kind == y.kind
            && x.params.len() == y.params.len()
            && (x.params.iter().zip(&y.params)).all(|(p, q)| p.value.key() == q.value.key())
            && x.ports == y.ports
            && x.scopes == y.scopes
            && x.signals == y.signals
            && x.items == y.items
            && x.block_decls == y.block_decls
            && x.port_defaults == y.port_defaults
            && x.open_inputs == y.open_inputs
            && x.pulled_ports == y.pulled_ports
            && x.module_attributes == y.module_attributes
            && x.children.len() == y.children.len()
            && x.interface_ports.len() == y.interface_ports.len()
            && (x.children.iter().zip(&y.children)).all(|(&c, &d)| {
                design[c].name == design[d].name
                    && design[c].attributes == design[d].attributes
                    && self.of(c) == self.of(d)
            })
            && (x.interface_ports.iter().zip(&y.interface_ports)).all(|(p, q)| {
                (&p.port, &p.index, &p.modport) == (&q.port, &q.index, &q.modport)
                    && self.of(p.interface) == self.of(q.interface)
            })
            && self.same_behavior(a, b)
    }

    fn same_behavior(&self, a: InstanceId, b: InstanceId) -> bool {
        let (x, y) = (self.behavior(a), self.behavior(b));
        let same_place = |p: InstanceId, q: InstanceId| match (
            self.place(a, &x.behind, p),
            self.place(b, &y.behind, q),
        ) {
            (Place::Own, Place::Own) => true,
            (Place::Below(p), Place::Below(q)) => p == q,
            (Place::Ports(p), Place::Ports(q)) => match self.by_signal {
                true => p == q,
                false => p.iter().any(|path| q.contains(path)),
            },
            (Place::Elsewhere(p, down), Place::Elsewhere(q, way)) => p == q && down == way,
            _ => false,
        };
        x.processes == y.processes
            && x.functions == y.functions
            && x.connections == y.connections
            && x.uses.len() == y.uses.len()
            && (x.uses.iter().zip(&y.uses)).all(|(p, q)| p.1 == q.1 && same_place(p.0, q.0))
            && (!self.by_signal || same_sharing(&x.behind, &y.behind))
    }

    fn behavior(&self, id: InstanceId) -> Behavior {
        let inst = &self.design[id];
        let mut out = Behavior {
            processes: inst.processes.clone(),
            functions: inst.functions.clone(),
            connections: Vec::new(),
            uses: Vec::new(),
            behind: HashMap::new(),
        };
        for (path, interface) in interfaces_behind(self.design, inst) {
            out.behind.entry(interface).or_default().push(path);
        }
        for &c in &inst.children {
            out.connections
                .extend_from_slice(&self.design[c].connections);
        }
        let none = InstanceId::from_slot(0);
        let uses = &mut out.uses;
        for c in &mut out.connections {
            for i in c.interface.iter_mut().flat_map(|c| &mut c.instances) {
                uses.push((std::mem::replace(i, none), 0));
            }
        }
        let mut take = |s: &mut SignalId| {
            uses.push((s.inst, s.index()));
            *s = SignalId::new(none, 0);
        };
        for p in &mut out.processes {
            p.visit_signals_mut(&mut take);
        }
        for f in &mut out.functions {
            f.body.visit_signals_mut(&mut take);
        }
        for e in out.connections.iter_mut().filter_map(|c| c.expr.as_mut()) {
            e.visit_signals_mut(&mut take);
        }
        out
    }

    fn place<'a>(
        &'a self,
        from: InstanceId,
        behind: &'a HashMap<InstanceId, Vec<String>>,
        at: InstanceId,
    ) -> Place<'a> {
        let (inst, other) = (&self.design[from], &self.design[at]);
        if from == at {
            return Place::Own;
        }
        if let Some(paths) = behind.get(&at) {
            return Place::Ports(paths);
        }
        match inst.relative(&other.path) {
            "" => self.elsewhere(from, at),
            below => Place::Below(below),
        }
    }

    fn elsewhere(&self, from: InstanceId, at: InstanceId) -> Place<'d> {
        self.looks_above.set(true);
        let design = self.design;
        let up = |id: &InstanceId| around(design, *id).map(|(above, _)| above);
        let above: Vec<InstanceId> = std::iter::successors(Some(from), up).collect();
        let (mut common, mut way) = (at, Vec::new());
        while let Some((next, place)) = around(design, common).filter(|_| !above.contains(&common))
        {
            way.push(place);
            common = next;
        }
        Place::Elsewhere(self.above.get(&self.written(common)).copied(), way)
    }

    /// The instance that holds the contents of `id`.
    fn written(&self, id: InstanceId) -> InstanceId {
        self.design.original(self.design[id].module.unwrap_or(id))
    }
}

/// Whether the paths that lead to one interface are the same in both.
fn same_sharing(
    a: &HashMap<InstanceId, Vec<String>>,
    b: &HashMap<InstanceId, Vec<String>>,
) -> bool {
    let sorted = |behind: &HashMap<InstanceId, Vec<String>>| {
        let mut paths: Vec<Vec<String>> = behind.values().cloned().collect();
        paths.sort_unstable();
        paths
    };
    sorted(a) == sorted(b)
}
