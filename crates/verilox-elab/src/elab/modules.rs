// SPDX-License-Identifier: Apache-2.0
//! Elaboration without expanding instances: each module once for each set of
//! parameter values, and instances that refer to it.

use std::collections::BTreeMap;
use std::rc::Rc;

use verilox_diag::Code;
use verilox_hir::internal as ast;
use verilox_hir::{DefKind, Definition};
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use super::{
    flatten_regions, Elab, IfaceBindings, Inherited, InstState, Override, Spawn, MAX_DEPTH,
};
use crate::check::Res;
use crate::scope::{Frame, Sym};
use crate::{Instance, InstanceId, InstanceKind, Param, SignalId};

/// A module elaborated on its own.
pub(super) struct Module {
    id: InstanceId,
    node: SyntaxNode,
    /// Elaborated without overrides, as a top module is.
    plain: bool,
    inherited: Inherited,
    ifaces: IfaceBindings,
    above: BTreeMap<String, Above>,
}

/// A module being elaborated on its own.
pub(super) struct Open {
    id: InstanceId,
    /// Name of the instance it was reached through.
    name: String,
    /// Where it is in `Elab::modules`.
    key: String,
    above: BTreeMap<String, Above>,
}

/// What a name looked for above a module was found to be.
#[derive(Clone, Debug, PartialEq)]
enum Above {
    /// The module, by the name of its instance.
    Own,
    Module(Option<InstanceId>),
}

/// What an interface instance was elaborated from.
pub(super) struct Interface {
    def: Definition,
    overrides: Vec<Override>,
    inherited: Inherited,
    ifaces: IfaceBindings,
}

fn same_inherited(a: &Inherited, b: &Inherited) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.0 == b.0 && a.1 == b.1)
}

fn has_params(def: &Definition) -> bool {
    let is_param = |n: &SyntaxNode| {
        n.kind() == SyntaxKind::ParamPortList || ast::has_token(n, SyntaxKind::KwParameter)
    };
    def.node.children().any(|c| is_param(&c))
}

impl Elab<'_> {
    /// Elaborates the top module `def` on its own.
    pub(super) fn top_module(&mut self, def: &Definition) -> InstanceId {
        let known = self.modules.values().flatten();
        if let Some(m) = known.into_iter().find(|m| {
            m.plain && m.ifaces.is_empty() && m.node == def.node && self.same_above(m, &def.name)
        }) {
            return m.id;
        }
        self.module(Spawn {
            def,
            name: def.name.clone(),
            path: String::new(),
            parent: None,
            overrides: Vec::new(),
            ifaces: IfaceBindings::new(),
            span: None,
            inherited: Vec::new(),
        })
    }

    fn module(&mut self, mut s: Spawn) -> InstanceId {
        let id = InstanceId::from_slot(self.instances.len());
        let plain = s.overrides.is_empty() && s.inherited.is_empty();
        s.path = self.module_path(&s.def.name, plain);
        let name = std::mem::replace(&mut s.name, s.path.clone());
        s.parent = None;
        s.span = None;
        let stack = std::mem::take(&mut self.stack);
        self.open.push(Open {
            id,
            name,
            key: String::new(),
            above: BTreeMap::new(),
        });
        self.instantiate(s);
        if let Some(open) = self.open.pop() {
            let modules = self.modules.get_mut(&open.key);
            if let Some(m) = modules.into_iter().flatten().find(|m| m.id == id) {
                m.above = open.above;
            }
        }
        self.stack = stack;
        id
    }

    /// The module name, numbered when another parameter set has it. A top
    /// module keeps the plain name.
    fn module_path(&mut self, name: &str, plain: bool) -> String {
        let is_top = self.opts.tops.iter().any(|t| t == name);
        let n = self.module_names.entry(name.to_string()).or_default();
        if (plain || !is_top) && !n.plain {
            n.plain = true;
            return name.to_string();
        }
        n.numbered += 1;
        format!("{name}#{}", n.numbered + 1)
    }

    /// Adds the module being elaborated as `id`, whose parameters are known,
    /// to those instances can refer to.
    pub(super) fn add_module(&mut self, s: &Spawn, id: InstanceId, plain: bool) {
        let inherited = match self.stack.last() {
            Some(st) => st.inherited.clone(),
            None => Vec::new(),
        };
        let key = self.instances[id].specialization();
        if let Some(open) = self.open.last_mut() {
            open.key.clone_from(&key);
        }
        self.modules.entry(key).or_default().push(Module {
            id,
            node: s.def.node.clone(),
            plain,
            inherited,
            ifaces: s.ifaces.clone(),
            above: BTreeMap::new(),
        });
    }

    /// An instance of a module that refers to the module's own elaboration.
    pub(super) fn refer(&mut self, mut s: Spawn) -> InstanceId {
        let span = self.spawn_span(&s);
        let id = self.instances.alloc(Instance::new(
            s.name.clone(),
            s.path.clone(),
            s.def.name.clone(),
            InstanceKind::Module,
            s.parent,
            span,
        ));
        if let Some(p) = s.parent {
            self.instances[p].children.push(id);
        }
        let overrides = s.overrides.clone();
        let inherited = s.inherited.clone();
        let deeper = self.header_params(id, &mut s);
        s.overrides = overrides;
        s.inherited = inherited;
        let module = match self.find_module(id, &s, &deeper) {
            Some(m) => {
                if self.open.iter().any(|o| o.id == m) {
                    self.endless(s.def, span);
                }
                m
            }
            None if self.open.len() >= MAX_DEPTH => {
                self.endless(s.def, span);
                return id;
            }
            None if !self.room_for(1, Some(span)) => return id,
            None => self.module(s),
        };
        let m = &self.instances[module];
        let contents = Instance {
            params: m.params.clone(),
            ports: m.ports.clone(),
            scopes: m.scopes.clone(),
            signals: m.signals.clone(),
            modports: m.modports.clone(),
            port_defaults: m.port_defaults.clone(),
            module: Some(module),
            ..self.instances[id].clone()
        };
        self.instances[id] = contents;
        id
    }

    fn endless(&mut self, def: &Definition, span: Span) {
        let message = format!("instantiation of '{}' recurses without end", def.name);
        self.diag(Code::RecursiveInst, Some(span), message);
    }

    /// Evaluates the parameters of instance `id` without elaborating the
    /// module, and returns the defparams for instances below it.
    fn header_params(&mut self, id: InstanceId, s: &mut Spawn) -> Inherited {
        use SyntaxKind::*;
        if s.overrides.is_empty() && s.inherited.is_empty() && !has_params(s.def) {
            return Vec::new();
        }
        let env = self.enter(id, s);
        let mut body = Vec::new();
        let mut header = true;
        for c in s.def.node.children() {
            match c.kind() {
                Name | EndLabel | Attribute => {}
                ImportDecl if header => self.import(&env, &c),
                ParamPortList => self.param_ports(&env, &c),
                _ => {
                    header = false;
                    body.push(c);
                }
            }
        }
        // A body after a parameter port list declares only localparams, which
        // matter when an override names one.
        let complete = |st: &InstState| st.has_port_list && !st.used.contains(&false);
        if !self.stack.last().is_some_and(complete) {
            let mut items = flatten_regions(body);
            items.retain(|n| {
                let is_enum = |n: &SyntaxNode| n.descendants().any(|d| d.kind() == EnumType);
                match n.kind() {
                    ImportDecl | TypedefDecl | FunctionDecl | ParamDecl => true,
                    DataDecl => is_enum(n),
                    _ => false,
                }
            });
            self.items(&env, items, true);
        }
        self.unused_overrides(&s.def.name);
        if let Some(f) = self.inst_frames.remove(&id) {
            self.frames[f] = Frame::default();
        }
        match self.stack.pop() {
            Some(st) => st.inherited,
            None => Vec::new(),
        }
    }

    fn find_module(&mut self, id: InstanceId, s: &Spawn, deeper: &Inherited) -> Option<InstanceId> {
        let values = |id: InstanceId| -> Vec<&Param> {
            let params = self.instances[id].params.iter();
            params.filter(|p| !p.local).collect()
        };
        let found = self.modules.get(&self.instances[id].specialization())?;
        let m = found.iter().find(|m| {
            m.node == s.def.node
                && same_inherited(&m.inherited, deeper)
                && self.same_ifaces(&m.ifaces, &s.ifaces)
                && values(m.id) == values(id)
                && self.same_above(m, &s.name)
        })?;
        let (module, above) = (m.id, m.above.clone());
        for name in above.keys().filter(|n| **n != s.name) {
            self.look_above(name);
        }
        Some(module)
    }

    fn same_ifaces(&self, a: &IfaceBindings, b: &IfaceBindings) -> bool {
        a.len() == b.len()
            && a.iter().all(|(port, (ia, ma))| {
                b.get(port).is_some_and(|(ib, mb)| {
                    ma == mb
                        && match (ia, ib) {
                            (Some(x), Some(y)) => x == y || self.same_interface(*x, *y),
                            (x, y) => x == y,
                        }
                })
            })
    }

    fn same_interface(&self, a: InstanceId, b: InstanceId) -> bool {
        match (self.interfaces.get(&a), self.interfaces.get(&b)) {
            (Some(x), Some(y)) => {
                x.def.node == y.def.node
                    && self.instances[a].params == self.instances[b].params
                    && same_inherited(&x.inherited, &y.inherited)
                    && self.same_ifaces(&x.ifaces, &y.ifaces)
            }
            _ => false,
        }
    }

    pub(crate) fn expands(&self) -> bool {
        self.opts.expand
    }

    /// The innermost open module, when nothing below it is being elaborated.
    pub(super) fn open_module(&self) -> Option<InstanceId> {
        let id = self.open.last()?.id;
        (self.current() == Some(id)).then_some(id)
    }

    pub(super) fn keep_interface(&mut self, id: InstanceId, s: &Spawn) {
        if self.opts.expand || s.def.kind != DefKind::Interface {
            return;
        }
        let interface = Interface {
            def: s.def.clone(),
            overrides: s.overrides.clone(),
            inherited: s.inherited.clone(),
            ifaces: s.ifaces.clone(),
        };
        self.interfaces.insert(id, Rc::new(interface));
    }

    /// The interface behind interface port `port` of module `id`: an equal
    /// one of the module's own, so that it names nothing outside itself.
    pub(super) fn port_interface(
        &mut self,
        id: InstanceId,
        port: &str,
        bound: InstanceId,
    ) -> Option<InstanceId> {
        let interface = self.interfaces.get(&bound)?.clone();
        let own = self.instantiate(Spawn {
            def: &interface.def,
            name: port.to_string(),
            path: format!("{}.{port}", self.instances[id].path),
            parent: Some(id),
            overrides: interface.overrides.clone(),
            ifaces: interface.ifaces.clone(),
            span: None,
            inherited: interface.inherited.clone(),
        });
        self.instances[id].children.retain(|c| *c != own);
        Some(own)
    }

    /// Looks `name` up as [`Elab::upward`] does, where instances above the
    /// module being elaborated are those it was reached through.
    pub(crate) fn upward_module(&mut self, name: &str) -> Option<InstanceId> {
        if self.stack.is_empty() {
            return None;
        }
        let inside = self.stack.iter().skip(1).rev().map(|st| st.id).find(|&id| {
            let inst = &self.instances[id];
            inst.name == name || inst.definition == name
        });
        inside.or_else(|| self.look_above(name))
    }

    /// The open modules and instances, outermost first.
    pub(crate) fn scope_chain(&self) -> Vec<InstanceId> {
        let mut chain: Vec<InstanceId> = self.open.iter().map(|o| o.id).collect();
        for st in &self.stack {
            if !chain.contains(&st.id) {
                chain.push(st.id);
            }
        }
        chain
    }

    pub(crate) fn is_open(&self, id: InstanceId) -> bool {
        self.open.iter().any(|o| o.id == id)
    }

    /// An instance named `name` declared in an open module above (LRM 23.8).
    /// Each module that depends on the answer notes one no reuse matches.
    pub(crate) fn instance_above(&mut self, name: &str) -> Option<InstanceId> {
        let mut found = None;
        for k in (0..self.open.len()).rev() {
            let id = self.open[k].id;
            let frame = self.inst_frame(id)?;
            if let Some(Sym::Instance(child)) = self.frames[frame].names.get(name).cloned() {
                found = Some((k, child));
                break;
            }
        }
        let (k, child) = found?;
        for o in &mut self.open[k + 1..] {
            o.above.insert(name.to_string(), Above::Module(Some(child)));
        }
        Some(child)
    }

    /// Finds the innermost open module that `name` names, and notes the
    /// answer in the modules it depends on.
    fn look_above(&mut self, name: &str) -> Option<InstanceId> {
        let named = |o: &Open| o.name == name || self.instances[o.id].definition == name;
        let hit = self.open.iter().rposition(named);
        let by_name = hit.is_some_and(|k| self.instances[self.open[k].id].definition != name);
        let found = hit.map(|k| self.open[k].id);
        for (j, o) in self.open.iter_mut().enumerate() {
            let answer = match hit {
                Some(k) if k > j || (k == j && !by_name) => continue,
                Some(k) if k == j => Above::Own,
                _ => Above::Module(found),
            };
            o.above.insert(name.to_string(), answer);
        }
        found
    }

    /// Whether the names that `m` looked for above itself mean the same for
    /// an instance `name` of the innermost open module.
    fn same_above(&self, m: &Module, name: &str) -> bool {
        m.above.iter().all(|(n, answer)| {
            let here = if n == name {
                Above::Own
            } else {
                let named = |o: &&Open| o.name == *n || self.instances[o.id].definition == *n;
                Above::Module(self.open.iter().rev().find(named).map(|o| o.id))
            };
            here == *answer
        })
    }

    /// `res`, found in the module that `via` refers to, as part of `via`.
    pub(crate) fn seen_through(&mut self, via: Option<InstanceId>, res: Res) -> Res {
        let Some(via) = via else { return res };
        match res {
            Res::Signal {
                ty,
                dir,
                id: Some(sig),
            } => {
                let inst = if self.instances[via].module == Some(sig.inst) {
                    Some(via)
                } else {
                    self.part(via, sig.inst)
                };
                let id = inst.map(|inst| SignalId { inst, ..sig });
                Res::Signal { ty, dir, id }
            }
            Res::Instance(id, modport) => match self.part(via, id) {
                Some(part) => Res::Instance(part, modport),
                None => Res::Opaque,
            },
            Res::InstArray(v, _) => Res::InstArray(v, Some(via)),
            Res::Block(f, _) => Res::Block(f, Some(via)),
            Res::Blocks(v, _) => Res::Blocks(v, Some(via)),
            other => other,
        }
    }

    /// Instance `id` of the module that `via` refers to, as an instance
    /// below `via`. Only references name it, so it is not among the children.
    fn part(&mut self, via: InstanceId, id: InstanceId) -> Option<InstanceId> {
        if let Some(&part) = self.parts.get(&(via, id)) {
            return Some(part);
        }
        let module = self.instances[via].module?;
        let parent = match self.instances[id].parent? {
            p if p == module => via,
            p => self.part(via, p)?,
        };
        if !self.room_for(1, None) {
            return None;
        }
        let above = self.instances[module].path.len();
        let path = format!(
            "{}{}",
            self.instances[via].path,
            &self.instances[id].path[above..]
        );
        let mut part = self.instances[id].clone();
        part.path = path;
        part.parent = Some(parent);
        part.children = Vec::new();
        part.processes = Vec::new();
        part.functions = Vec::new();
        part.connections = Vec::new();
        if part.kind != InstanceKind::Blackbox {
            part.module = part.module.or(Some(id));
        }
        let part = self.instances.alloc(part);
        self.parts.insert((via, id), part);
        Some(part)
    }

    /// Whether `id` is an instance whose module was not elaborated, because
    /// of endless recursion or the instance limit.
    pub(crate) fn is_unknown_module(&self, id: InstanceId) -> bool {
        let inst = &self.instances[id];
        !self.opts.expand
            && inst.kind == InstanceKind::Module
            && inst.parent.is_some()
            && inst.module.is_none()
    }
}
