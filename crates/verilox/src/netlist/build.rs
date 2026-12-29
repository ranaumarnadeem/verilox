// SPDX-License-Identifier: Apache-2.0
//! A netlist from an elaborated design.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use verilox_codegen::internal::{attribute_text, param_text, Modules};
use verilox_const::Bit;
use verilox_elab::internal::{
    block_decls, cell_arrays, connected, interface_ports, is_packed, items, joined, path_below,
    port_default, pull, wired,
};
use verilox_elab::ir::{Expr, ExprKind, Process, ProcessKind, Stmt, UnaryOp};
use verilox_elab::{self as elab, Base, Design, Direction, InstanceKind, Ty};
use verilox_hir::internal as ast;
use verilox_hir::Library;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use super::{
    Assign, Attribute, Cell, Gate, Instance, InstanceId, Module, ModuleId, Net, NetBit, NetId,
    Netlist, Parameter, PinEnd, Port, Slots, Text, Use,
};

pub(super) fn netlist(design: &Design, lib: &Library) -> Netlist {
    ast::with_stack(lib, |lib| build(design, lib))
}

fn build(design: &Design, lib: &Library) -> Netlist {
    let written = Modules::new(design, lib);
    let list: Vec<(Arc<str>, elab::InstanceId)> = written
        .list()
        .map(|(name, id)| (Arc::from(name), id))
        .collect();
    let ids = list.iter().enumerate();
    let names: HashMap<Arc<str>, ModuleId> = ids
        .map(|(k, (name, _))| (name.clone(), ModuleId::new(k)))
        .collect();
    let module_of = |id| names.get(written.name(id)?).copied();
    let reader = Reader {
        design,
        lib,
        module_of: &module_of,
        modules: &list,
        has_paths: OnceCell::new(),
    };
    let mut diagnostics = Vec::new();
    let mut modules = Vec::new();
    for (k, (name, id)) in list.iter().enumerate() {
        let module = reader.structure(name, *id).unwrap_or_else(|| {
            let text = written.text(k);
            diagnostics.extend(text.diagnostics);
            as_text(design, *id, name, text.text, &module_of)
        });
        modules.push(module);
    }
    let texts = list.iter().zip(&modules).filter(|(_, m)| m.is_text());
    let mut named = HashSet::new();
    for ((_, id), m) in texts {
        let own: Vec<_> = paths(design, lib, *id).flatten().collect();
        if let Some(text) = m.text.as_ref().filter(|_| !own.is_empty()) {
            named.extend(own);
            named.extend(roots(&text.verilog).filter(|n| names.contains_key(n.as_str())));
        }
    }
    Netlist {
        paths: named,
        directions: HashMap::new(),
        modules: Slots::new(modules),
        shared: written.shared(),
        diagnostics,
        names: names.clone(),
    }
}

/// The names in `text` that a period follows. The elaborated Verilog starts a
/// path with the name of a module where the source leaves it out.
fn roots(text: &str) -> impl Iterator<Item = String> + '_ {
    let parts = text.split('.');
    parts.filter_map(|part| match part.strip_suffix(' ') {
        Some(escaped) => Some(escaped.rsplit_once('\\')?.1.to_string()),
        None => {
            let in_name = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
            let start = part.trim_end_matches(in_name).len();
            Some(part[start..].to_string())
        }
    })
}

/// The names on each path into another instance that a module writes.
fn paths(
    design: &Design,
    lib: &Library,
    id: elab::InstanceId,
) -> impl Iterator<Item = Vec<String>> {
    let inst = &design[id];
    let last = |n: &str| n.rsplit('.').next().unwrap_or(n).to_string();
    let children = inst.children.iter().map(|&c| &design[c]);
    let interfaces = children.filter(|c| c.kind == InstanceKind::Interface);
    let own: HashSet<String> = inst
        .signals
        .iter()
        .map(|s| last(&s.name))
        .chain(interfaces.map(|c| last(c.name.split('[').next().unwrap_or(&c.name))))
        .chain(interface_ports(inst).iter().map(|p| p.port.clone()))
        .chain(inst.params.iter().map(|p| p.name.clone()))
        .collect();
    let decl = lib.find(&inst.definition).map(|d| d.node.clone());
    let nodes = decl.into_iter().flat_map(|d| d.descendants());
    let members = nodes.filter(|n| n.kind() == SyntaxKind::MemberExpr);
    members.filter_map(move |n| {
        let root = root(&n);
        let outside = root.as_ref().is_none_or(|name| !own.contains(name));
        outside.then(|| root.into_iter().chain(ast::name_of(&n)).collect())
    })
}

/// The first name of a path.
fn root(e: &SyntaxNode) -> Option<String> {
    let mut e = e.clone();
    while e.kind() != SyntaxKind::NameExpr {
        e = ast::first_expr(&e)?;
    }
    ast::path_segments(&e).into_iter().next()
}

/// The attributes before `node`, or `None` when a value is an expression. Of
/// several with one name the last counts (LRM 5.12).
fn literal_attributes(node: &SyntaxNode) -> Option<Vec<Attribute>> {
    let mut found: Vec<Attribute> = Vec::new();
    for list in ast::attributes(node) {
        for spec in ast::children(&list, SyntaxKind::AttrSpec) {
            let name = ast::ident_text(&ast::first_token(&spec)?);
            let value = match ast::first_expr(&spec) {
                Some(e) if e.kind() == SyntaxKind::LiteralExpr => {
                    Some(ast::tokens(&e).map(|t| t.text().to_string()).collect())
                }
                Some(_) => return None,
                None => None,
            };
            found.retain(|a| a.name != name);
            found.push(Attribute { name, value });
        }
    }
    Some(found)
}

fn attributes(list: &[elab::Attribute]) -> Vec<Attribute> {
    let one = |a: &elab::Attribute| Attribute {
        name: a.name.clone(),
        value: attribute_text(&a.value),
    };
    list.iter().map(one).collect()
}

/// Bits of a port or signal, with the elements of its unpacked dimensions.
fn width(ty: &Ty) -> u32 {
    let sizes = ty.unpacked_sizes();
    sizes.iter().fold(ty.width(), |w, &n| w.saturating_mul(n))
}

fn as_text(
    design: &Design,
    id: elab::InstanceId,
    name: &Arc<str>,
    verilog: String,
    module_of: &dyn Fn(elab::InstanceId) -> Option<ModuleId>,
) -> Module {
    let inst = &design[id];
    let ports = inst.ports.iter().map(|p| Port {
        name: p.name.as_str().into(),
        direction: p.direction,
        width: p.ty.as_ref().map_or(0, width),
        net: None,
        is_vector: p.ty.as_ref().is_some_and(is_vector),
    });
    let cells = inst.children.iter().filter_map(|&c| match design[c].kind {
        InstanceKind::Blackbox => Some(Cell::Undefined(design[c].definition.as_str().into())),
        _ => module_of(c).map(Cell::Module),
    });
    let text = Text {
        verilog,
        cells: cells.collect(),
        is_interface: inst.kind == InstanceKind::Interface,
    };
    Module {
        name: name.clone(),
        attributes: attributes(&inst.module_attributes),
        ports: ports.collect(),
        nets: Slots::new(Vec::new()),
        instances: Slots::new(Vec::new()),
        assigns: Vec::new(),
        uses: Vec::new(),
        others: Vec::new(),
        net_names: HashMap::new(),
        instance_names: HashMap::new(),
        text: Some(text),
    }
}

/// Whether values of the type are bits that any net can hold.
fn is_vector(ty: &Ty) -> bool {
    let structure = !matches!(ty.base, Base::Struct | Base::Union) || is_packed(ty);
    ty.is_integral()
        && ty.four_state
        && ty.base != Base::Enum
        && ty.unpacked.is_empty()
        && ty.width() > 0
        && structure
}

/// The range of a net that is declared as `ty`, or `None` when the type has
/// more to it than one range.
fn plain_range(ty: &Ty) -> Option<Option<(i64, i64)>> {
    match ty.packed.as_slice() {
        [] if ty.width() == 1 => Some(None),
        [range] if ty.elem_width == 1 && ty.members.is_empty() => Some(Some(*range)),
        _ => None,
    }
}

/// Whether a strength or a delay is part of the assignments in `node`.
fn is_timed(node: &SyntaxNode) -> bool {
    let timed = |k| matches!(k, SyntaxKind::Strength | SyntaxKind::DelayControl);
    node.children().any(|c| timed(c.kind()))
}

struct Reader<'a> {
    design: &'a Design,
    lib: &'a Library,
    module_of: &'a dyn Fn(elab::InstanceId) -> Option<ModuleId>,
    modules: &'a [(Arc<str>, elab::InstanceId)],
    has_paths: OnceCell<bool>,
}

impl Reader<'_> {
    /// Whether text can name what is inside a module, which then has to stay
    /// as it is written.
    fn has_paths(&self) -> bool {
        let path = |id| paths(self.design, self.lib, id).next();
        let find = || self.modules.iter().any(|&(_, id)| path(id).is_some());
        *self.has_paths.get_or_init(find)
    }

    /// The module as nets and instances, unless it does more than connect them.
    fn structure(&self, name: &Arc<str>, id: elab::InstanceId) -> Option<Module> {
        let inst = &self.design[id];
        self.is_connections(id)?;
        let mut nets = Vec::new();
        let mut net_names = HashMap::new();
        for (k, s) in inst.signals.iter().enumerate() {
            let range = plain_range(&s.ty);
            if !is_vector(&s.ty) || range.is_none() && self.has_paths() {
                return None;
            }
            let name: Arc<str> = s.name.as_str().into();
            net_names.insert(name.clone(), NetId::new(k));
            nets.push(Net {
                name,
                width: s.ty.width(),
                range: range.unwrap_or(Some((i64::from(s.ty.width()) - 1, 0))),
                signed: s.ty.signed,
                attributes: attributes(&s.attributes),
            });
        }
        let mut ports = Vec::new();
        for p in inst.ports.iter() {
            let net = *net_names.get(p.name.as_str())?;
            ports.push(Port {
                name: p.name.as_str().into(),
                direction: p.direction,
                width: nets[net.index()].width,
                net: Some(net),
                is_vector: true,
            });
        }
        let (mut assigns, gates) = self.items(id)?;
        let mut instances = Vec::new();
        let mut instance_names = HashMap::new();
        for (k, &c) in inst.children.iter().enumerate() {
            let child = self.instance(id, c, &mut assigns)?;
            if net_names.contains_key(&child.name) {
                return None;
            }
            instance_names.insert(child.name.clone(), InstanceId::new(k));
            instances.push(child);
        }
        let mut unnamed = 0;
        for mut gate in gates {
            while gate.name.is_empty() {
                unnamed += 1;
                let name = format!("gate_{unnamed}");
                let used = net_names.contains_key(name.as_str())
                    || instance_names.contains_key(name.as_str());
                if !used {
                    gate.name = name.into();
                }
            }
            let taken = net_names.contains_key(&gate.name);
            let id = InstanceId::new(instances.len());
            if taken || instance_names.insert(gate.name.clone(), id).is_some() {
                return None;
            }
            instances.push(gate);
        }
        let mut uses = vec![Vec::new(); nets.len()];
        for (k, i) in instances.iter().enumerate() {
            let instance = InstanceId::new(k);
            for (at, bit) in (0..).zip(&i.bits) {
                if let NetBit::Net(net, _) = bit {
                    uses[net.index()].push(Use { instance, at });
                }
            }
        }
        uses.iter_mut().for_each(Vec::shrink_to_fit);
        let mut others = vec![0; nets.len()];
        for p in &ports {
            if let Some(net) = p.net {
                others[net.index()] += p.width;
            }
        }
        let assigned = assigns.iter().flat_map(|a| a.target.iter().chain(&a.value));
        for bit in assigned {
            if let NetBit::Net(net, _) = bit {
                others[net.index()] += 1;
            }
        }
        Some(Module {
            name: name.clone(),
            attributes: attributes(&inst.module_attributes),
            ports,
            nets: Slots::new(nets),
            instances: Slots::new(instances),
            assigns,
            uses,
            others,
            net_names,
            instance_names,
            text: None,
        })
    }

    /// Whether the instance is a module of instances and plain assignments.
    fn is_connections(&self, id: elab::InstanceId) -> Option<()> {
        let inst = &self.design[id];
        let plain = inst.kind == InstanceKind::Module
            && interface_ports(inst).is_empty()
            && joined(inst).is_empty()
            && block_decls(inst)
                .iter()
                .filter_map(|i| i.node(self.lib))
                .all(|n| !is_function(n.kind()))
            && inst.signals.iter().all(|s| wired(inst, &s.name).is_none())
            && inst.ports.iter().all(|p| {
                let known = matches!(
                    p.direction,
                    Direction::In | Direction::Out | Direction::InOut
                );
                known && port_default(inst, &p.name).is_none()
            })
            && inst
                .processes
                .iter()
                .all(|p| p.kind == ProcessKind::Continuous);
        let arrays = cell_arrays(self.design, id);
        let wide = |c: &verilox_elab::ir::Connection| c.expr.as_ref().is_some_and(|e| e.width > 1);
        let shared =
            |&(c, ..): &(elab::InstanceId, u32, u32)| self.design[c].connections.iter().any(wide);
        // LRM 23.3.3.5: whether the elements split a connection depends on
        // the width of the port, which is unknown.
        if !plain || arrays.iter().any(shared) {
            return None;
        }
        if !inst.params.is_empty() && self.has_paths() {
            return None;
        }
        let decl = self.lib.find(&inst.definition)?;
        if decl.node.children().any(|c| is_function(c.kind())) {
            return None;
        }
        Some(())
    }

    /// The assignments and the built-in gates, or `None` when there are other
    /// items. A gate without a name has an empty one.
    fn items(&self, id: elab::InstanceId) -> Option<(Vec<Assign>, Vec<Instance>)> {
        let inst = &self.design[id];
        let (mut assigns, mut gates) = (Vec::new(), Vec::new());
        let mut processes = inst.processes.iter();
        for item in items(inst) {
            let node = item.node(self.lib)?;
            let count = match node.kind() {
                SyntaxKind::Instantiation => {
                    let mut hier = ast::children(&node, SyntaxKind::HierInstance);
                    let array = hier.any(|h| ast::child(&h, SyntaxKind::UnpackedDim).is_some());
                    if array && self.has_paths() {
                        return None;
                    }
                    0
                }
                SyntaxKind::ContinuousAssign if !is_timed(&node) => {
                    ast::children(&node, SyntaxKind::AssignItem).count()
                }
                SyntaxKind::Declarator if pull(&node).is_none() => {
                    let decl = node.parent()?;
                    if decl.kind() != SyntaxKind::NetDecl || is_timed(&decl) {
                        return None;
                    }
                    1
                }
                SyntaxKind::GateInstantiation if !is_timed(&node) => {
                    let kind = Gate::named(ast::first_token(&node)?.text())?;
                    let attributes = literal_attributes(&node)?;
                    for g in ast::children(&node, SyntaxKind::GateInstance) {
                        let name = ast::name_of(&g).unwrap_or_default();
                        let name = match item.scope.as_str() {
                            scope if scope.is_empty() || name.is_empty() => name,
                            scope => format!("{scope}.{name}"),
                        };
                        let mut gate = self.gate(id, kind, &g, name, &mut processes)?;
                        gate.attributes.clone_from(&attributes);
                        gates.push(gate);
                    }
                    0
                }
                _ => return None,
            };
            for _ in 0..count {
                assigns.push(self.assign(id, &processes.next()?.body)?);
            }
        }
        processes.next().is_none().then_some((assigns, gates))
    }

    /// The gate at `node`, which `processes` go on with: one for each output.
    fn gate<'p>(
        &self,
        id: elab::InstanceId,
        kind: Gate,
        node: &SyntaxNode,
        name: String,
        processes: &mut impl Iterator<Item = &'p Process>,
    ) -> Option<Instance> {
        let terminals = match ast::child(node, SyntaxKind::ArgList) {
            Some(list) => list.children().count(),
            None => ast::exprs(node).count(),
        };
        let outputs = match kind.is_single_input() {
            true => terminals.checked_sub(1)?,
            false => 1,
        };
        if terminals < Gate::MIN_PINS || ast::child(node, SyntaxKind::UnpackedDim).is_some() {
            return None;
        }
        let one = |e: &Expr| <[NetBit; 1]>::try_from(self.bits(id, e)?).ok();
        let mut bits = Vec::new();
        for k in 0..outputs {
            let process = processes.next()?;
            let Stmt::Assign { lhs, rhs, .. } = &process.body else {
                return None;
            };
            let [target] = lhs.as_slice() else {
                return None;
            };
            if Some(process.span) != self.lib.span(node) {
                return None;
            }
            let [output] = one(target)?;
            bits.insert(
                k,
                match output {
                    NetBit::Net(..) => output,
                    _ => NetBit::Open,
                },
            );
            if k == 0 {
                let mut inputs = Vec::new();
                let mut value = match &rhs.kind {
                    ExprKind::Unary(UnaryOp::Not, e) if kind.is_inverted() => e.as_ref(),
                    _ => rhs,
                };
                for _ in outputs + 1..terminals {
                    let ExprKind::Binary(_, first, last) = &value.kind else {
                        return None;
                    };
                    inputs.extend(one(last)?);
                    value = first;
                }
                inputs.extend(one(value)?);
                inputs.reverse();
                bits.extend(inputs);
            }
        }
        Some(gate(kind, name.into(), bits))
    }

    fn assign(&self, id: elab::InstanceId, body: &Stmt) -> Option<Assign> {
        let Stmt::Assign { lhs, rhs, .. } = body else {
            return None;
        };
        let mut target = Vec::new();
        for e in lhs.iter().rev() {
            target.extend(self.bits(id, e)?);
        }
        let value = extended(self.bits(id, rhs)?, target.len(), rhs.signed);
        // A constant is a target outside its net.
        let pairs = target.into_iter().zip(value);
        let (target, value) = pairs.filter(|(t, _)| matches!(t, NetBit::Net(..))).unzip();
        Some(Assign { target, value })
    }

    /// The child `c` of `id`. What an output drives beyond its width becomes
    /// an assignment.
    fn instance(
        &self,
        id: elab::InstanceId,
        c: elab::InstanceId,
        assigns: &mut Vec<Assign>,
    ) -> Option<Instance> {
        let child = &self.design[c];
        let cell = match child.kind {
            InstanceKind::Module => Cell::Module((self.module_of)(c)?),
            InstanceKind::Blackbox => Cell::Undefined(child.definition.as_str().into()),
            _ => return None,
        };
        let known = child.kind == InstanceKind::Module;
        let mut pins = Vec::new();
        let mut all = Vec::new();
        for (conn, port, _) in connected(child) {
            let mut bits = match &conn.expr {
                Some(e) => self.bits(id, e)?,
                None => Vec::new(),
            };
            if known {
                let port = port?;
                let ty = port.ty.as_ref().filter(|ty| is_vector(ty))?;
                let width = ty.width() as usize;
                let signed = conn.expr.as_ref().is_some_and(|e| e.signed);
                match port.direction {
                    Direction::In if conn.expr.is_some() => bits = extended(bits, width, signed),
                    Direction::In | Direction::InOut => bits.resize(width, NetBit::Open),
                    Direction::Out => {
                        let above = bits.split_off(width.min(bits.len()));
                        if !above.is_empty() {
                            assigns.push(above_port(&bits, above, ty.signed));
                        }
                        bits.resize(width, NetBit::Open);
                        let outside = |b: &&mut NetBit| matches!(b, NetBit::Const(_));
                        let outside = bits.iter_mut().filter(outside);
                        outside.for_each(|b| *b = NetBit::Open);
                    }
                    _ => return None,
                }
            }
            all.extend(bits);
            pins.push(PinEnd {
                name: conn.port.clone(),
                direction: port.map(|p| p.direction),
                end: u32::try_from(all.len()).ok()?,
            });
        }
        let set = child.params.iter().filter(|p| !known && !p.local);
        let parameters = set.map(|p| Parameter {
            name: p.name.clone(),
            value: param_text(&p.value),
        });
        all.shrink_to_fit();
        pins.shrink_to_fit();
        Some(Instance {
            name: path_below(self.design, c, id).into(),
            cell,
            parameters: parameters.collect(),
            attributes: attributes(&child.attributes),
            pins,
            bits: all,
        })
    }

    /// The bits of `e`, the lowest first, or `None` when it computes them.
    fn bits(&self, id: elab::InstanceId, e: &Expr) -> Option<Vec<NetBit>> {
        let nothing = NetBit::Const(Bit::X);
        let bits: Vec<NetBit> = match &e.kind {
            ExprKind::Const(v) => (0..e.width).map(|i| NetBit::Const(v.get(i))).collect(),
            ExprKind::Signal { signal, lsb, .. } => {
                let own = self.design[id].signals.get(signal.index());
                let width = own.filter(|_| signal.instance() == id)?.ty.width();
                let net = NetId::new(signal.index());
                let bit = |i| match i < width {
                    true => NetBit::Net(net, i),
                    false => nothing,
                };
                (0..e.width).map(|i| bit(lsb.saturating_add(i))).collect()
            }
            ExprKind::Slice { base, lsb, .. } => {
                let base = self.bits(id, base)?;
                let bit = |i: u32| base.get(lsb.saturating_add(i) as usize).copied();
                (0..e.width).map(|i| bit(i).unwrap_or(nothing)).collect()
            }
            ExprKind::Concat(parts) => {
                let mut bits = Vec::new();
                for p in parts.iter().rev() {
                    bits.extend(self.bits(id, p)?);
                }
                bits
            }
            ExprKind::Replicate(n, e) => self.bits(id, e)?.repeat(*n as usize),
            _ => return None,
        };
        (bits.len() == e.width as usize).then_some(bits)
    }
}

/// A gate with a bit for each pin.
pub(super) fn gate(kind: Gate, name: Arc<str>, bits: Vec<NetBit>) -> Instance {
    let count = bits.len();
    let pin = |k: usize| PinEnd {
        name: k.to_string().into(),
        direction: Some(kind.direction(k, count)),
        end: k as u32 + 1,
    };
    Instance {
        name,
        cell: Cell::Gate(kind),
        parameters: Vec::new(),
        attributes: Vec::new(),
        pins: (0..count).map(pin).collect(),
        bits,
    }
}

fn is_function(k: SyntaxKind) -> bool {
    matches!(
        k,
        SyntaxKind::FunctionDecl | SyntaxKind::TaskDecl | SyntaxKind::LetDecl
    )
}

/// LRM 10.7: cut to `width` bits, or extended by the sign or zeros.
fn extended(mut bits: Vec<NetBit>, width: usize, signed: bool) -> Vec<NetBit> {
    let sign = bits.last().copied().filter(|_| signed);
    bits.resize(width, sign.unwrap_or(NetBit::Const(Bit::Zero)));
    bits
}

/// What the nets `above` those that a port drives get (LRM 23.3.3).
fn above_port(driven: &[NetBit], above: Vec<NetBit>, signed: bool) -> Assign {
    let sign = driven.last().copied().filter(|_| signed);
    let fill = sign.unwrap_or(NetBit::Const(Bit::Zero));
    let nets = above.into_iter().filter(|b| matches!(b, NetBit::Net(..)));
    let target: Vec<NetBit> = nets.collect();
    Assign {
        value: vec![fill; target.len()],
        target,
    }
}
