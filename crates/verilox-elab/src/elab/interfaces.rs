// SPDX-License-Identifier: Apache-2.0
//! Interface ports and the interfaces they are bound to.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use verilox_diag::Code;
use verilox_hir::internal as ast;
use verilox_hir::{DefKind, Definition};
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use super::{direction_of, element_name, has_net_type, Conn, Elab, Spawn};
use crate::check::{res_of, Res};
use crate::ir::ConnectedInterface;
use crate::scope::{Env, Modport, Sym};
use crate::ty::Ty;
use crate::{BoundPort, Direction, InstanceId, InstanceKind};

/// Most modport port expressions that lead through one another.
const MAX_PORT_EXPRS: usize = 16;

/// What an interface port is bound to.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Binding {
    /// The interface, or that of each element of an array, leftmost first.
    /// Empty when it is not known.
    pub elements: Vec<(Vec<i64>, InstanceId)>,
    pub modport: Option<String>,
}

pub(super) type Bindings = HashMap<String, Binding>;

/// An interface port as a module declares it.
pub(super) struct Declared {
    name: String,
    /// Empty for a generic one.
    interface: String,
    modport: Option<String>,
    dims: usize,
    span: Option<Span>,
}

/// The number of elements in each dimension of an array.
fn sizes<'i>(indices: impl Iterator<Item = &'i [i64]>) -> Vec<usize> {
    let mut seen: Vec<HashSet<i64>> = Vec::new();
    for index in indices {
        seen.resize(index.len(), HashSet::new());
        for (dim, i) in seen.iter_mut().zip(index) {
            dim.insert(*i);
        }
    }
    seen.iter().map(HashSet::len).collect()
}

impl Binding {
    fn sizes(&self) -> Vec<usize> {
        sizes(self.elements.iter().map(|(k, _)| k.as_slice()))
    }
}

impl Elab<'_> {
    /// Interface name and modport of an interface port declaration.
    pub(super) fn iface_port_type(&self, p: &SyntaxNode) -> Option<(String, Option<String>)> {
        if let Some(ipt) = ast::child(p, SyntaxKind::InterfacePortType) {
            let names: Vec<String> = ast::children(&ipt, SyntaxKind::Name)
                .filter_map(|n| ast::name_text(&n))
                .collect();
            if ast::has_token(&ipt, SyntaxKind::KwInterface) {
                return Some((String::new(), names.first().cloned()));
            }
            return Some((names.first().cloned()?, names.get(1).cloned()));
        }
        if direction_of(p).is_some() || has_net_type(p) {
            return None;
        }
        let dt = ast::child(p, SyntaxKind::DataType)?;
        if dt.children().count() != 1 {
            return None;
        }
        let tn = ast::child(&dt, SyntaxKind::TypeName)?;
        let segs = ast::path_segments(&tn);
        let [n] = segs.as_slice() else { return None };
        self.lib
            .find(n)
            .filter(|d| d.kind == DefKind::Interface)
            .map(|d| (d.name.clone(), None))
    }

    fn declared_ports(&mut self, def: &Definition) -> Rc<Vec<Declared>> {
        if let Some(known) = self.declared_ports.get(&def.node) {
            return known.clone();
        }
        let mut found = Vec::new();
        let mut add = |ty: &SyntaxNode, p: &SyntaxNode| {
            if let (Some((interface, modport)), Some(name)) =
                (self.iface_port_type(ty), ast::name_of(p))
            {
                found.push(Declared {
                    name,
                    interface,
                    modport,
                    dims: ast::children(p, SyntaxKind::UnpackedDim).count(),
                    span: self.lib.span(p),
                });
            }
        };
        if let Some(list) = ast::child(&def.node, SyntaxKind::PortList) {
            ast::children(&list, SyntaxKind::AnsiPort).for_each(|p| add(&p, &p));
        } else if ast::child(&def.node, SyntaxKind::NonAnsiPortList).is_some() {
            for c in def.node.children() {
                if matches!(c.kind(), SyntaxKind::DataDecl | SyntaxKind::PortDecl) {
                    ast::children(&c, SyntaxKind::Declarator).for_each(|p| add(&c, &p));
                }
            }
            let names = Self::port_names(def);
            found.retain(|p| names.contains(&p.name));
        }
        let found = Rc::new(found);
        self.declared_ports.insert(def.node.clone(), found.clone());
        found
    }

    /// Whether `decl` declares interface ports that a port list without
    /// types names (LRM 23.2.2.1).
    pub(super) fn is_port_of(&self, decl: &SyntaxNode) -> bool {
        let Some(st) = self.stack.last().filter(|st| !st.port_order.is_empty()) else {
            return false;
        };
        let first = || ast::name_of(&ast::child(decl, SyntaxKind::Declarator)?);
        let listed = |name: String| st.port_order.iter().any(|(p, ..)| *p == name);
        self.iface_port_type(decl).is_some() && first().is_some_and(listed)
    }

    pub(super) fn interface_ports(&mut self, env: &Env, decl: &SyntaxNode) {
        let Some((_, modport)) = self.iface_port_type(decl) else {
            return;
        };
        for d in ast::children(decl, SyntaxKind::Declarator) {
            if let Some(name) = ast::name_of(&d) {
                self.interface_port(env, &d, &name, modport.clone());
                if let Some(st) = self.stack.last_mut() {
                    st.port_dirs.insert(name, Direction::Interface);
                }
            }
        }
    }

    /// What the interface ports of each instance of `def` are bound to, for
    /// one instantiation with the elements `indices`.
    pub(super) fn bind_ports(
        &mut self,
        env: &Env,
        hier: &SyntaxNode,
        def: &Definition,
        conns: &HashMap<String, Conn>,
        indices: &[Option<Vec<i64>>],
    ) -> Vec<Bindings> {
        let mut out = vec![Bindings::new(); indices.len()];
        let array = sizes(indices.iter().flatten().map(Vec::as_slice));
        let inst = ast::name_of(hier).unwrap_or_default();
        for port in self.declared_ports(def).iter() {
            let conn = conns.get(&port.name);
            let span = conn.and_then(|c| c.span).or_else(|| self.lib.span(hier));
            let Some(res) = self.port_operand(env, &port.name, conn, span, &inst) else {
                continue;
            };
            let binding = match self.port_binding(res, port) {
                Ok(b) => b,
                Err(Some(what)) => {
                    let message = format!("interface port '{}' of '{inst}' {what}", port.name);
                    self.diag(Code::InterfacePort, span, message);
                    continue;
                }
                Err(None) => continue,
            };
            let have = binding.sizes();
            // LRM 23.3.3.5: an array over all instances is split.
            let split = !array.is_empty() && have.len() == port.dims + array.len();
            if !(split && have.starts_with(&array) || have.len() == port.dims) {
                let what = match (port.dims, have.len()) {
                    (0, _) => "is connected to an array of interfaces",
                    (_, 0) => "is an array but is connected to one interface",
                    _ => "is connected to an array of another shape",
                };
                let message = format!("interface port '{}' of '{inst}' {what}", port.name);
                self.diag(Code::InterfacePort, span, message);
                continue;
            }
            let each = binding.elements.len() / indices.len().max(1);
            for (k, ports) in out.iter_mut().enumerate() {
                let elements = match split {
                    true => binding.elements[k * each..(k + 1) * each]
                        .iter()
                        .map(|(i, id)| (i[array.len()..].to_vec(), *id))
                        .collect(),
                    false => binding.elements.clone(),
                };
                let modport = binding.modport.clone();
                ports.insert(port.name.clone(), Binding { elements, modport });
            }
        }
        out
    }

    /// What the connection of an interface port names.
    fn port_operand(
        &mut self,
        env: &Env,
        port: &str,
        conn: Option<&Conn>,
        span: Option<Span>,
        inst: &str,
    ) -> Option<Res> {
        use SyntaxKind::*;
        let expr = match conn {
            Some(Conn { expr: Some(e), .. }) => e,
            Some(c) if c.implicit => {
                let found = self.lookup(env, port).map(res_of);
                if found.is_none() {
                    let message = format!(
                        "no interface '{port}' for the implicit connection of port '{port}'"
                    );
                    self.diag(Code::Undeclared, span, message);
                }
                return found;
            }
            _ => {
                let message = format!("interface port '{port}' of '{inst}' is not connected");
                self.diag(Code::InterfacePort, span, message);
                return None;
            }
        };
        match self.resolve(env, expr) {
            None => {
                self.undeclared(env, expr);
                None
            }
            Some(Res::Missing(message)) => {
                self.missing(expr, message);
                None
            }
            Some(Res::Opaque)
                if !matches!(
                    expr.kind(),
                    NameExpr | MemberExpr | SelectExpr | ParenExpr | Error
                ) =>
            {
                Some(Res::Const(None))
            }
            res => res,
        }
    }

    /// The interfaces that `res` is, or why `port` cannot be bound to it.
    fn port_binding(&mut self, res: Res, port: &Declared) -> Result<Binding, Option<String>> {
        let (elements, modport) = match res {
            Res::Instance(id, modport) => (Rc::new(vec![(Vec::new(), id)]), modport),
            Res::InstArray {
                elements, modport, ..
            } => (elements, modport),
            Res::Opaque => return Err(None),
            _ => (Rc::default(), None),
        };
        let Some(&(_, first)) = elements.first() else {
            return Err(Some("is not connected to an interface".into()));
        };
        let bound = &self.instances[first];
        if bound.kind != InstanceKind::Interface {
            return Err(Some("is not connected to an interface".into()));
        }
        if !port.interface.is_empty() && bound.definition != port.interface {
            return Err(Some(format!(
                "is connected to a '{}', not a '{}'",
                bound.definition, port.interface
            )));
        }
        if let Some(m) = port.modport.as_ref() {
            if !bound.modports.iter().any(|x| x.name == *m) {
                let message = format!("'{m}' is not a modport of '{}'", bound.definition);
                self.diag(Code::Undeclared, port.span, message);
            }
        }
        // LRM 25.5: a modport may be named in the header, in the connection,
        // or in both when it is the same one.
        match (&port.modport, &modport) {
            (Some(own), Some(given)) if own != given => Err(Some(format!(
                "uses modport '{own}' but is connected through modport '{given}'"
            ))),
            _ => Ok(Binding {
                elements: elements.to_vec(),
                modport,
            }),
        }
    }

    /// Reports interface ports of `child` that are arrays of another size
    /// than what `bound` gives them, which is known once it is elaborated.
    pub(super) fn check_sizes(
        &mut self,
        hier: &SyntaxNode,
        conns: &HashMap<String, Conn>,
        bound: &Bindings,
        child: InstanceId,
    ) {
        let child = self.instances[child].module.unwrap_or(child);
        let inst = &self.instances[child];
        let unbound = |p: &&crate::Port| {
            let given = bound.get(&p.name);
            given.is_some_and(|b| !b.elements.is_empty())
                && !inst.interface_ports.iter().any(|b| b.port == p.name)
        };
        let ports: Vec<String> = inst
            .ports
            .iter()
            .filter(unbound)
            .map(|p| p.name.clone())
            .collect();
        for port in ports {
            let span = conns.get(&port).and_then(|c| c.span);
            let span = span.or_else(|| self.lib.span(hier));
            let message = format!(
                "interface port '{port}' of '{}' is connected to an array of another shape",
                ast::name_of(hier).unwrap_or_default()
            );
            self.diag(Code::InterfacePort, span, message);
        }
    }

    /// Notes in the connections of the instances `ids` what their interface
    /// ports are bound to.
    pub(super) fn note_interfaces(&mut self, bound: &[Bindings], ids: &[InstanceId]) {
        for (ports, id) in bound.iter().zip(ids).filter(|(b, _)| !b.is_empty()) {
            for c in &mut self.instances[*id].connections {
                if let Some(b) = ports.get(&*c.port) {
                    c.interface = Some(Box::new(ConnectedInterface {
                        instances: b.elements.iter().map(|e| e.1).collect(),
                        modport: b.modport.clone(),
                    }));
                }
            }
        }
    }

    /// Whether a top module is being elaborated, whose ports nothing is
    /// connected to.
    fn at_top(&self) -> bool {
        match self.expands() {
            true => self.stack.len() == 1,
            false => self.stack.len() == 1 && self.is_only_open(),
        }
    }

    /// Interfaces with their default parameters for port `p` of a top module.
    fn default_interfaces(
        &mut self,
        p: &SyntaxNode,
        name: &str,
        indices: &[Vec<i64>],
    ) -> Vec<(Vec<i64>, InstanceId)> {
        let decl = match p.kind() {
            SyntaxKind::Declarator => p.parent(),
            _ => Some(p.clone()),
        };
        let interface = decl.and_then(|d| self.iface_port_type(&d)).map(|t| t.0);
        let def = interface.and_then(|i| self.lib.find(&i).cloned());
        let (Some(def), Some(top)) = (def.filter(|d| d.kind == DefKind::Interface), self.current())
        else {
            let span = self.lib.span(p);
            let message = format!("interface port '{name}' of a top module has no interface");
            self.diag(Code::InterfacePort, span, message);
            return Vec::new();
        };
        if !self.room_for(indices.len(), self.lib.span(p)) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for index in indices {
            let name = element_name(name, index);
            let id = self.instantiate(Spawn {
                def: &def,
                path: format!("{}.{name}", self.instances[top].path),
                name,
                parent: Some(top),
                overrides: Vec::new(),
                ifaces: Bindings::new(),
                span: self.lib.span(p),
                inherited: Vec::new(),
            });
            out.push((index.clone(), id));
        }
        out
    }

    /// Declares interface port `p`.
    pub(super) fn interface_port(
        &mut self,
        env: &Env,
        p: &SyntaxNode,
        name: &str,
        modport: Option<String>,
    ) {
        let bound = self.stack.last().and_then(|st| st.ifaces.get(name));
        let mut binding = bound.cloned().unwrap_or_default();
        let indices = self.array_indices(env, p);
        let array = indices.is_some();
        let indices = indices.unwrap_or_else(|| vec![Vec::new()]);
        if binding.elements.is_empty() && self.at_top() {
            binding.elements = self.default_interfaces(p, name, &indices);
        }
        let mut modport = modport.or(binding.modport.clone());
        let mut elements = Vec::new();
        if sizes(indices.iter().map(Vec::as_slice)) == binding.sizes() {
            for (index, (_, bound)) in indices.into_iter().zip(&binding.elements) {
                let given = |id: InstanceId| self.instances[id].parent != self.current();
                let own = match self.open_module().filter(|_| given(*bound)) {
                    Some(m) => self.port_interface(m, &element_name(name, &index), *bound),
                    None => Some(*bound),
                };
                let (Some(own), Some(id)) = (own, self.current()) else {
                    continue;
                };
                let known = &self.instances[own].modports;
                modport = modport.filter(|m| known.iter().any(|x| x.name == *m));
                self.instances[id].interface_ports.push(BoundPort {
                    port: name.to_string(),
                    index: index.clone(),
                    interface: own,
                    modport: modport.clone(),
                });
                elements.push((index, own));
            }
        }
        let sym = match array {
            true => Sym::IfaceArray {
                elements: Rc::new(elements),
                modport,
            },
            false => Sym::IfacePort {
                iface: elements.first().map(|e| e.1),
                modport,
            },
        };
        self.define(env, name.to_string(), sym);
    }

    /// The type `b.t` of the interface behind port `b` (LRM 6.18).
    pub(crate) fn port_type(&mut self, env: &Env, x: &SyntaxNode) -> Ty {
        if let Some(Sym::Type(t)) = self.lookup_expr(env, x) {
            return Rc::unwrap_or_clone(t);
        }
        if !matches!(self.resolve(env, x), Some(Res::Opaque)) {
            let span = self.lib.span(x);
            let message = format!("unknown type '{}'", ast::text(x));
            self.diag(Code::UnknownType, span, message);
        }
        Ty::logic(1, false)
    }

    pub(super) fn modport(&mut self, env: &Env, node: &SyntaxNode) {
        let Some(id) = self.current() else { return };
        for item in ast::children(node, SyntaxKind::ModportItem) {
            let Some(name) = ast::name_of(&item) else {
                continue;
            };
            let mut dir = Direction::InOut;
            let mut members = Vec::new();
            let mut exprs = Vec::new();
            for p in ast::children(&item, SyntaxKind::ModportPort) {
                if let Some(d) = direction_of(&p) {
                    dir = d;
                }
                if ast::has_token(&p, SyntaxKind::KwImport)
                    || ast::has_token(&p, SyntaxKind::KwExport)
                {
                    continue;
                }
                if let Some(m) = ast::name_of(&p) {
                    if ast::has_token(&p, SyntaxKind::Dot) {
                        self.has_port_exprs = true;
                        exprs.push((m.clone(), ast::first_expr(&p)));
                    }
                    members.push((m, dir));
                }
            }
            self.instances[id].modports.push(Modport {
                name: name.clone(),
                members,
            });
            self.define(env, name, Sym::Modport(Rc::new(exprs)));
        }
    }

    /// Checks that the interface declares what a modport lists.
    pub(crate) fn check_modport(&mut self, env: &Env, node: &SyntaxNode) {
        let ports = |item| ast::children(&item, SyntaxKind::ModportPort).collect::<Vec<_>>();
        for p in ast::children(node, SyntaxKind::ModportItem).flat_map(ports) {
            for x in ast::exprs(&p) {
                self.rvalue(env, &x);
            }
            let other = [
                SyntaxKind::Dot,
                SyntaxKind::KwImport,
                SyntaxKind::KwExport,
                SyntaxKind::KwClocking,
            ];
            if other.iter().any(|k| ast::has_token(&p, *k)) {
                continue;
            }
            if let Some(name) = ast::name_of(&p) {
                if self.lookup(env, &name).is_none() {
                    let message = format!("undeclared identifier '{name}'");
                    self.diag(Code::Undeclared, self.lib.span(&p), message);
                }
            }
        }
    }

    /// The expression that port `name` of modport `modport` stands for, when
    /// it has one, and the scope of the interface to read it in.
    pub(crate) fn modport_expr(
        &mut self,
        env: &Env,
        id: InstanceId,
        modport: &str,
        name: &str,
    ) -> Option<(Option<SyntaxNode>, Env)> {
        if !self.has_port_exprs || env.port_exprs > MAX_PORT_EXPRS {
            return None;
        }
        let frame = self.inst_frame(id)?;
        let Some(Sym::Modport(exprs)) = self.frames[frame].names.get(modport) else {
            return None;
        };
        let (_, x) = exprs.iter().find(|(n, _)| n == name)?;
        let at = Env {
            frames: vec![self.unit, frame],
            type_prefix: format!("{}.", self.instances[id].definition),
            port_exprs: env.port_exprs + 1,
            ..Env::default()
        };
        Some((x.clone(), at))
    }

    /// The expression that `e` stands for, when it names a port of a modport
    /// that has one.
    #[inline]
    pub(crate) fn port_expr(&mut self, env: &Env, e: &SyntaxNode) -> Option<(SyntaxNode, Env)> {
        match self.has_port_exprs && e.kind() == SyntaxKind::MemberExpr {
            true => self.member_port_expr(env, e),
            false => None,
        }
    }

    fn member_port_expr(&mut self, env: &Env, e: &SyntaxNode) -> Option<(SyntaxNode, Env)> {
        let base = ast::first_expr(e)?;
        let Res::Instance(id, Some(modport)) = self.resolve(env, &base)? else {
            return None;
        };
        let (x, at) = self.modport_expr(env, id, &modport, &ast::name_of(e)?)?;
        Some((x?, at))
    }

    /// The type of the modport port that stands for `x`: a part-select keeps
    /// the indices it has in the signal, as slang reads it.
    pub(crate) fn port_expr_ty(&mut self, at: &Env, x: &SyntaxNode) -> Option<Ty> {
        use SyntaxKind::*;
        let part = [Colon, PlusColon, MinusColon];
        if x.kind() == SelectExpr && part.iter().any(|k| ast::has_token(x, *k)) {
            let sub: Vec<SyntaxNode> = ast::exprs(x).collect();
            let mut ty = self.expr_ty(at, sub.first()?)?;
            if let Some((low, high)) = self.element_range(at, x, &sub) {
                let dims = match ty.unpacked.is_empty() {
                    true => {
                        let whole = ty.msb_lsb();
                        if ty.packed.is_empty() {
                            ty = Ty::logic(1, false);
                            ty.packed.push(whole);
                        }
                        ty.signed = false;
                        ty.elem_name = None;
                        &mut ty.packed
                    }
                    false => &mut ty.unpacked,
                };
                if let Some(range) = dims.first_mut() {
                    *range = match range.0 >= range.1 {
                        true => (high, low),
                        false => (low, high),
                    };
                }
                ty.name = None;
                return Some(ty);
            }
        }
        self.expr_ty(at, x)
    }
}
