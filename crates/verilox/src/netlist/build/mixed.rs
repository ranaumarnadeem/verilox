// SPDX-License-Identifier: Apache-2.0
//! A module that does more than connect instances and nets.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use verilox_analysis::internal::total_width;
use verilox_codegen::internal::{ItemText, Modules, Parts, PortValue, SignalText, MARKS};
use verilox_diag::Diagnostic;
use verilox_elab::internal::{block_path, interface_ports, items, port_default, wired, Item};
use verilox_elab::ir::{Expr, ExprKind, Process, ProcessKind, Stmt};
use verilox_elab::{self as elab, Base, Direction, InstanceKind, SignalKind, Ty};
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use super::super::logic::{parts, words, Access, Declared, Part, Piece, Role, Type};
use super::super::{Assign, Cell, Instance, Module, Net, NetBit, NetId};
use super::{
    attributes, dimensions, is_timed, is_vector, plain_range, pull, Computed, Reader, Scope,
};

/// What is done with the bits of a net from one number up to another.
type Ranges = Vec<(NetId, Role, u32, u32)>;

/// The processes of an instance by the scope and the place of their item.
type Processes<'a> = HashMap<(&'a str, Span), Vec<&'a Process>>;

struct Builder<'r, 'a> {
    reader: &'r Reader<'a>,
    scope: &'r Scope,
    processes: Processes<'r>,
    m: Module,
    gates: Vec<Instance>,
    /// Nets that a procedure can write to.
    procedural: HashSet<NetId>,
    /// How many children are placed.
    placed: usize,
}

impl Reader<'_> {
    /// The module with its nets, instances and what else it does as text.
    pub(super) fn with_logic(
        &self,
        name: &Arc<str>,
        id: elab::InstanceId,
        written: &Modules,
        number: usize,
    ) -> Option<(Module, Vec<Diagnostic>)> {
        let inst = &self.design[id];
        let is_plain = |p: &elab::Port| {
            let known = matches!(
                p.direction,
                Direction::In | Direction::Out | Direction::InOut
            );
            known && port_default(inst, &p.name).is_none()
        };
        let is_module = inst.kind == InstanceKind::Module && interface_ports(inst).is_empty();
        if !is_module || !inst.ports.iter().all(is_plain) {
            return None;
        }
        let mut next = 0;
        let nets = inst.signals.iter().map(|s| {
            let is_net = block_path(s).is_none() && dimensions(&s.ty).is_some();
            is_net.then(|| {
                next += 1;
                NetId::new(next - 1)
            })
        });
        let scope = Scope {
            id,
            nets: nets.collect(),
        };
        let wanted = |c, port: &str| self.is_computed(&scope, c, port);
        let (parts, diagnostics) = written.parts(number, &wanted)?;
        let mut processes = Processes::new();
        for p in &inst.processes {
            let place = processes.entry((p.scope.as_str(), p.span)).or_default();
            place.push(p);
        }
        let mut b = Builder {
            reader: self,
            scope: &scope,
            processes,
            m: Module {
                attributes: attributes(&inst.module_attributes),
                ..Module::new(name.clone())
            },
            gates: Vec::new(),
            procedural: HashSet::new(),
            placed: 0,
        };
        for (s, text) in inst.signals.iter().zip(&parts.signals) {
            b.signal(inst, s, text)?;
        }
        self.push_ports(&mut b.m, id)?;
        b.declarations(&parts)?;
        let list = items(inst);
        for text in &parts.items {
            let item = list.get(text.number)?;
            let node = item.node(self.lib)?;
            if b.place(item, &node, text).is_none() {
                b.keep(item, &node, text)?;
            }
        }
        let gates = std::mem::take(&mut b.gates);
        b.m.push_gates(gates)?;
        if b.placed != inst.children.len() {
            return None;
        }
        // A path can lead a procedure of another module to a variable.
        let named = (0..self.modules.len()).flat_map(|k| self.paths(k));
        let named: HashSet<&str> = named.map(String::as_str).collect();
        let is_named = |n: &Net| n.name.rsplit('.').next().is_some_and(|n| named.contains(n));
        let by_path = b.m.nets().filter(|(_, n)| is_named(n));
        b.procedural.extend(by_path.map(|(id, _)| id));
        b.m.make_wires(&b.procedural);
        b.m.uses.iter_mut().for_each(Vec::shrink_to_fit);
        Some((b.m, diagnostics))
    }

    /// Whether a port is connected to more than bits of nets.
    fn is_computed(&self, scope: &Scope, child: elab::InstanceId, port: &str) -> bool {
        let child = &self.design[child];
        let expr = child.connections.iter().find(|c| *c.port == *port);
        let ty = child.port(port).and_then(|p| p.ty.as_ref());
        let takes_all = ty.is_none_or(is_vector);
        let expr = expr.and_then(|c| c.expr.as_ref());
        expr.is_some_and(|e| !takes_all || self.bits(scope, e).is_none())
    }
}

impl Module {
    /// Makes a wire of each variable that something drives as it drives a net,
    /// unless a procedure writes to it too.
    fn make_wires(&mut self, procedural: &HashSet<NetId>) {
        let targets = self.assigns.iter().flat_map(|a| &a.target);
        let assigned = targets.filter_map(|b| match b {
            NetBit::Net(net, _) => Some(*net),
            _ => None,
        });
        let mut driven: HashSet<NetId> = assigned.collect();
        let uses = self.logic.items.iter().flat_map(|p| &p.uses);
        let drives = uses.filter(|a| a.role == Role::Drives);
        driven.extend(drives.map(|a| a.net));
        for (id, net) in self.nets().filter(|(_, n)| n.is_variable()) {
            let is_driver = |d: Option<Direction>| d != Some(Direction::In);
            if net.declared.as_ref().is_some_and(|d| d.initial.is_empty())
                && self.pins_on(id).any(|(pin, _)| is_driver(pin.direction))
            {
                driven.insert(id);
            }
        }
        for id in driven.difference(procedural) {
            let Some(net) = self.nets.get_mut(id.index()) else {
                continue;
            };
            // LRM 6.7.1: a net has a type of four states.
            let can_be_wire = |d: &Declared| {
                d.initial.is_empty() && d.ty.as_ref().is_none_or(|ty| ty.is_four_state)
            };
            if let Some(d) = net.declared.as_mut().filter(|d| can_be_wire(d)) {
                d.variable = None;
                if d.wired.is_none() && d.ty.is_none() {
                    net.declared = None;
                }
            }
        }
    }
}

/// Whether the item only pulls nets.
fn is_pull(node: &SyntaxNode) -> bool {
    let pulls = |k| matches!(k, SyntaxKind::KwPullup | SyntaxKind::KwPulldown);
    let gate = ast::first_token(node).filter(|_| node.kind() == SyntaxKind::GateInstantiation);
    pull(node).is_some() || gate.is_some_and(|t| pulls(t.kind()))
}

/// The items that make up the item at `node`, each with a place of its own.
fn places(node: &SyntaxNode) -> Vec<SyntaxNode> {
    let kind = match node.kind() {
        SyntaxKind::ContinuousAssign => SyntaxKind::AssignItem,
        SyntaxKind::GateInstantiation => SyntaxKind::GateInstance,
        SyntaxKind::Instantiation => SyntaxKind::HierInstance,
        _ => return vec![node.clone()],
    };
    ast::children(node, kind).collect()
}

impl<'r> Builder<'r, '_> {
    /// What the marks in a text stand around. Signals come first.
    fn parts(&self, text: &str) -> Option<Vec<Part>> {
        parts(text, |name| match self.m.net(name) {
            Some(net) => Part::Net(net),
            None => Part::Own(name.into()),
        })
    }

    /// The types, parameters and functions of the module.
    fn declarations(&mut self, texts: &Parts) -> Option<()> {
        let piece = |b: &Self, text: &str| {
            Some(Piece {
                parts: b.parts(text)?,
                cells: Vec::new(),
                uses: Vec::new(),
                has_paths: texts.has_paths || texts.has_imports,
            })
        };
        if !texts.head.is_empty() {
            self.m.logic.push_head(piece(self, &texts.head)?);
        }
        if !texts.functions.is_empty() {
            self.m
                .logic
                .push_declaration(piece(self, &texts.functions)?);
        }
        self.procedural.extend(&self.m.logic.named);
        let outside = texts.outside.iter().map(|n| n.as_str().into());
        self.m.logic.outside.extend(outside);
        Some(())
    }

    fn signal(&mut self, inst: &elab::Instance, s: &elab::Signal, text: &SignalText) -> Option<()> {
        if block_path(s).is_some() {
            return Some(());
        }
        let is_variable = s.kind == SignalKind::Var;
        let wired = wired(inst, &s.name);
        let Some((dims, unpacked)) = dimensions(&s.ty) else {
            if inst.port(&s.name).is_some() {
                return None;
            }
            let kind = if is_variable { "" } else { "wire " };
            let [open, close] = MARKS;
            let (name, ty, dims) = (&s.name, &text.ty, &text.dims);
            let value = text.initial.as_ref().map(|v| format!(" {v}"));
            let value = value.unwrap_or_default();
            let gap = if dims.is_empty() { "" } else { " " };
            let text = format!("  {kind}{ty} {open}{name}{close}{gap}{dims}{value};\n");
            let piece = Piece {
                parts: self.parts(&text)?,
                cells: Vec::new(),
                uses: Vec::new(),
                has_paths: false,
            };
            self.m.logic.push_declaration(piece);
            return Some(());
        };
        let range = plain_range(&s.ty);
        let is_enum = s.ty.base == Base::Enum && text.is_named;
        let is_plain = matches!(s.ty.base, Base::Logic | Base::Reg | Base::Enum) && !is_enum;
        let is_plain = is_plain && range.is_some() && s.ty.four_state && unpacked == 0;
        let initial = match &text.initial {
            Some(value) => self.parts(value)?,
            None => Vec::new(),
        };
        if initial.iter().any(|p| matches!(p, Part::Net(_))) {
            return None;
        }
        let ty = match is_plain {
            true => None,
            false => Some(Type {
                text: self.parts(&text.ty)?,
                after: text.dims.clone(),
                dims,
                unpacked,
                is_vector: is_vector(&s.ty),
                is_enum,
                is_four_state: s.ty.four_state,
            }),
        };
        let keyword = match s.ty.base {
            Base::Reg => "reg",
            _ => "logic",
        };
        let declared = Declared {
            variable: is_variable.then_some(keyword),
            wired,
            ty,
            initial,
        };
        let is_wire = !is_variable && wired.is_none() && declared.ty.is_none();
        let width = total_width(&s.ty);
        let net = Net {
            name: s.name.as_str().into(),
            width,
            range: match range.filter(|_| is_plain) {
                Some(range) => range,
                None => Some((i64::from(width) - 1, 0)),
            },
            signed: s.ty.signed,
            attributes: attributes(&s.attributes),
            declared: (!is_wire).then(|| Box::new(declared)),
        };
        self.m.logic.note_net(&net);
        if !text.ty.contains('{') {
            let names = net.ty().map(|ty| words(&self.m.text_of(&ty.text)));
            self.m.logic.outside.extend(names.into_iter().flatten());
        }
        self.m.push_net(net);
        Some(())
    }

    /// The processes of an item, or `None` when not each place in it has some.
    fn processes(&self, item: &'r Item, node: &SyntaxNode) -> Option<Vec<&'r Process>> {
        let mut found = Vec::new();
        for place in places(node) {
            let span = self.reader.lib.span_in(item.unit, &place)?;
            found.extend(self.processes.get(&(item.scope.as_str(), span))?);
        }
        Some(found)
    }

    /// The item as assignments between nets or as instances.
    fn place(&mut self, item: &'r Item, node: &SyntaxNode, text: &ItemText) -> Option<()> {
        match node.kind() {
            SyntaxKind::ContinuousAssign if !is_timed(node) => self.assigns(item, node),
            SyntaxKind::Declarator if pull(node).is_none() => {
                let decl = node.parent()?;
                let is_net = decl.kind() == SyntaxKind::NetDecl && !is_timed(&decl);
                is_net.then(|| self.assigns(item, node))?
            }
            SyntaxKind::GateInstantiation => {
                let processes = self.processes(item, node)?;
                let mut left = processes.into_iter();
                let gates = self.reader.gates(self.scope, item, node, &mut left)?;
                left.next().is_none().then(|| self.gates.extend(gates))
            }
            SyntaxKind::Instantiation => self.instances(text),
            _ => None,
        }
    }

    fn assigns(&mut self, item: &'r Item, node: &SyntaxNode) -> Option<()> {
        let processes = self.processes(item, node)?;
        if processes.len() != places(node).len() {
            return None;
        }
        let assign = |p: &&Process| self.reader.assign(self.scope, &p.body);
        let assigns: Option<Vec<Assign>> = processes.iter().map(assign).collect();
        let assigns = assigns?;
        // Only a value of its own type can be assigned to an enum.
        let takes_bits = |b: &NetBit| match b {
            NetBit::Net(net, _) => self.m[*net].ty().is_none_or(|ty| ty.is_vector),
            _ => true,
        };
        let mut targets = assigns.iter().flat_map(|a| &a.target);
        if !targets.all(takes_bits) {
            return None;
        }
        for a in assigns {
            self.m.push_assign(a.target, a.value);
        }
        Some(())
    }

    fn instances(&mut self, text: &ItemText) -> Option<()> {
        let reader = self.reader;
        let first = &reader.design[*text.children.first()?];
        let is_array = text.children.len() > 1 || first.name.ends_with(']');
        if is_array && first.kind != InstanceKind::Blackbox && reader.has_paths() {
            return None;
        }
        let (mut assigns, mut computed) = (Vec::new(), Vec::new());
        let instances = match text.children.as_slice() {
            [c] => {
                let list = Some(&mut computed);
                vec![reader.instance(self.scope, *c, &mut assigns, list)?]
            }
            group => reader.instances(self.scope, group, &mut assigns)?,
        };
        let taken =
            |i: &Instance| self.m.instance(&i.name).is_some() || self.m.net(&i.name).is_some();
        if instances.iter().any(taken) {
            return None;
        }
        let mut instances = instances;
        if let [instance] = instances.as_mut_slice() {
            let mut new = Vec::new();
            for c in &computed {
                let mut values = text.values.iter();
                let value = values.find(|v| *v.port == *c.connection.port)?;
                let parts = self.parts(&value.text)?;
                new.push((c, self.net_for(instance, c, value)?, parts));
            }
            for (c, net, value) in new {
                let id = self.m.push_net(net);
                let bits = (0..).zip(instance.bits.iter_mut().skip(c.start).take(c.width));
                bits.for_each(|(k, b)| *b = NetBit::Net(id, k));
                self.compute(id, c, value, text.has_paths);
            }
        }
        self.placed += text.children.len();
        for i in instances {
            self.m.push_instance(i);
        }
        for a in assigns {
            self.m.push_assign(a.target, a.value);
        }
        Some(())
    }

    /// A net for what an input is connected to.
    fn net_for(&self, instance: &Instance, c: &Computed, value: &PortValue) -> Option<Net> {
        let width = u32::try_from(c.width).ok()?;
        let ty = |of_port: &Ty| {
            let (text, after) = value.ty.as_ref()?;
            let (dims, unpacked) = dimensions(of_port)?;
            Some(Box::new(Declared {
                variable: (!of_port.four_state).then_some("logic"),
                wired: None,
                ty: Some(Type {
                    text: self.parts(text)?,
                    after: after.clone(),
                    dims,
                    unpacked,
                    is_vector: false,
                    is_enum: of_port.base == Base::Enum,
                    is_four_state: of_port.four_state,
                }),
                initial: Vec::new(),
            }))
        };
        let declared = match c.ty {
            Some(of_port) => Some(ty(of_port)?),
            None => None,
        };
        let name = format!("{}_{}", instance.name, c.connection.port);
        Some(Net {
            name: self.m.free_name(&name).into(),
            width,
            range: (width > 1 || declared.is_some()).then(|| (i64::from(width) - 1, 0)),
            signed: false,
            attributes: Vec::new(),
            declared,
        })
    }

    /// Assigns to `net` what an input is connected to.
    fn compute(&mut self, net: NetId, c: &Computed, value: Vec<Part>, has_paths: bool) {
        let mut parts = vec![
            Part::Text("  assign ".to_string()),
            Part::Net(net),
            Part::Text(" = ".to_string()),
        ];
        parts.extend(value);
        parts.push(Part::Text(";\n".to_string()));
        let mut ranges = vec![(net, Role::Drives, 0, self.m[net].width)];
        if let Some(e) = &c.connection.expr {
            self.reads(e, &mut ranges);
        }
        self.push(parts, Vec::new(), ranges, Role::Reads, has_paths);
    }

    /// The item as text.
    fn keep(&mut self, item: &'r Item, node: &SyntaxNode, text: &ItemText) -> Option<()> {
        let parts = self.parts(&text.text)?;
        let design = self.reader.design;
        let mut ranges = Ranges::new();
        let processes = self.processes(item, node);
        let children = text.children.iter().map(|c| &design[*c]);
        for (conn, port, _) in children.flat_map(super::connected) {
            let Some(e) = &conn.expr else { continue };
            match port.map(|p| p.direction) {
                Some(Direction::In) => self.reads(e, &mut ranges),
                Some(Direction::Out) => self.drives(e, Role::Drives, &mut ranges),
                _ => self.drives(e, Role::Unknown, &mut ranges),
            }
        }
        for p in processes.iter().flatten() {
            self.process(p, &mut ranges);
        }
        let known = processes.is_some() || !text.children.is_empty();
        let other = match known {
            true => Role::Reads,
            // A pull that never counts has no process.
            false if is_pull(node) => Role::Drives,
            false => Role::Unknown,
        };
        let continuous = |p: &&Process| p.kind == ProcessKind::Continuous;
        let is_procedure = processes.iter().flatten().any(|p| !continuous(p));
        let writes = |role: Role| match role {
            Role::Drives => is_procedure,
            Role::Reads => false,
            Role::Unknown => true,
        };
        let written = ranges.iter().filter(|r| writes(r.1)).map(|r| r.0);
        self.procedural.extend(written);
        let cells = text.children.iter().map(|&c| self.reader.cell(c));
        let cells: Option<Vec<Cell>> = cells.collect();
        self.placed += text.children.len();
        self.push(parts, cells?, ranges, other, text.has_paths);
        Some(())
    }

    /// Adds an item. What it does with nets that it names but that are not in
    /// `ranges` is `other`.
    fn push(
        &mut self,
        parts: Vec<Part>,
        cells: Vec<Cell>,
        mut ranges: Ranges,
        other: Role,
        has_paths: bool,
    ) {
        let mut piece = Piece {
            parts,
            cells,
            uses: Vec::new(),
            has_paths,
        };
        let used: HashSet<NetId> = ranges.iter().map(|r| r.0).collect();
        let rest: HashSet<NetId> = piece.nets().filter(|n| !used.contains(n)).collect();
        ranges.extend(rest.iter().map(|&n| (n, other, 0, self.m[n].width)));
        if other == Role::Unknown {
            self.procedural.extend(&rest);
        }
        ranges.sort_unstable_by_key(|&(net, role, low, end)| (net, role as u8, low, end));
        for (net, role, low, end) in ranges {
            match piece.uses.last_mut() {
                Some(a) if (a.net, a.role) == (net, role) && low <= a.end => a.end = a.end.max(end),
                _ => piece.uses.push(Access {
                    net,
                    low,
                    end,
                    role,
                }),
            }
        }
        self.m.logic.push_item(piece);
    }

    /// The bits of nets at `e`, whether it selects them or not.
    fn range(&self, e: &Expr) -> Option<(NetId, u32, u32)> {
        let (signal, low) = match &e.kind {
            ExprKind::Signal { signal, lsb, .. } => (signal, Some(*lsb)),
            ExprKind::Dynamic { signal, .. } => (signal, None),
            _ => return None,
        };
        let is_own = signal.instance() == self.scope.id;
        let net = self.scope.nets.get(signal.index()).filter(|_| is_own);
        let net = (*net?)?;
        let width = self.m[net].width;
        let (low, end) = match low {
            Some(low) => (low, low.saturating_add(e.width)),
            None => (0, width),
        };
        Some((net, low.min(width), end.min(width)))
    }

    fn reads(&self, e: &Expr, out: &mut Ranges) {
        e.visit(&mut |e| {
            let range = self.range(e);
            out.extend(range.map(|(net, low, end)| (net, Role::Reads, low, end)));
        });
    }

    /// `e` as a target, or as something that can be one.
    fn drives(&self, e: &Expr, role: Role, out: &mut Ranges) {
        match &e.kind {
            ExprKind::Signal { .. } => {}
            ExprKind::Dynamic { index, .. } => self.reads(index, out),
            ExprKind::Slice { base, .. } => return self.drives(base, role, out),
            ExprKind::Select { base, index, .. } => {
                self.reads(index, out);
                return self.drives(base, role, out);
            }
            ExprKind::Concat(list) => return list.iter().for_each(|e| self.drives(e, role, out)),
            _ => return self.reads(e, out),
        }
        let range = self.range(e);
        out.extend(range.map(|(net, low, end)| (net, role, low, end)));
    }

    fn process(&self, p: &Process, out: &mut Ranges) {
        p.events.iter().for_each(|e| self.reads(&e.expr, out));
        let mut called = Vec::new();
        self.statement(&p.body, out, &mut called);
        let functions = &self.reader.design[self.scope.id].functions;
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(name) = called.pop() {
            let function = functions.iter().find(|f| f.name == name);
            if let Some(f) = function.filter(|_| seen.insert(name)) {
                self.statement(&f.body, out, &mut called);
            }
        }
    }

    fn statement(&self, s: &Stmt, out: &mut Ranges, called: &mut Vec<String>) {
        let mut read = |e: &Expr, out: &mut Ranges| {
            self.reads(e, out);
            e.visit(&mut |e| {
                if let ExprKind::Call(name, _) = &e.kind {
                    called.push(name.clone());
                }
            });
        };
        match s {
            Stmt::Assign { lhs, rhs, .. } => {
                lhs.iter().for_each(|e| self.drives(e, Role::Drives, out));
                read(rhs, out);
            }
            Stmt::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                read(cond, out);
                self.statement(then_branch, out, called);
                if let Some(s) = else_branch {
                    self.statement(s, out, called);
                }
            }
            Stmt::Case {
                selector,
                items,
                default,
                ..
            } => {
                read(selector, out);
                for item in items {
                    item.labels.iter().for_each(|e| read(e, out));
                }
                let bodies = items.iter().map(|i| &i.body);
                for s in bodies.chain(default.as_deref()) {
                    self.statement(s, out, called);
                }
            }
            Stmt::Block(list) => list.iter().for_each(|s| self.statement(s, out, called)),
            Stmt::Loop { body, .. } => self.statement(body, out, called),
            Stmt::Call(name, args) => {
                // A system task such as `$readmemh` can write to a variable.
                for e in args {
                    self.drives(e, Role::Unknown, out);
                }
                called.push(name.clone());
            }
            Stmt::Return(Some(e)) => read(e, out),
            _ => {}
        }
    }
}
