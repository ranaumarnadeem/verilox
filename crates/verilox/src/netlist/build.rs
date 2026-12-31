// SPDX-License-Identifier: Apache-2.0
//! A netlist from an elaborated design.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use verilox_analysis::internal::total_width;
use verilox_codegen::internal::{attribute_text, param_text, Modules};
use verilox_const::Bit;
use verilox_elab::internal::{
    block_decls, cell_arrays, connected, elem_name, interface_ports, is_packed, is_resizable,
    items, joined, path_below, port_default, pull, wired,
};
use verilox_elab::ir::{Connection, Expr, ExprKind, Process, ProcessKind, Stmt, UnaryOp};
use verilox_elab::{self as elab, Base, Design, Direction, InstanceKind, Ty};
use verilox_hir::internal as ast;
use verilox_hir::{DefKind, Library};
use verilox_syntax::{SyntaxKind, SyntaxNode};

use super::{
    Assign, Attribute, Cell, Gate, Instance, Module, ModuleId, Net, NetBit, NetId, Netlist,
    Parameter, PinEnd, Port, Slots, Text,
};

mod mixed;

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
        functions: functions(lib),
        paths: vec![OnceCell::new(); list.len()],
    };
    let mut diagnostics = Vec::new();
    let mut modules = Vec::new();
    for (k, (name, id)) in list.iter().enumerate() {
        let structure = reader.structure(name, *id).map(|m| (m, Vec::new()));
        let found = structure.or_else(|| reader.with_logic(name, *id, &written, k));
        let (module, found) = found.unwrap_or_else(|| {
            let text = written.text(k);
            (reader.as_text(*id, name, text.text), text.diagnostics)
        });
        diagnostics.extend(found);
        modules.push(module);
    }
    let mut named: HashSet<String> = HashSet::new();
    for (k, m) in modules.iter().enumerate() {
        if !m.is_text() && !m.logic.has_paths() {
            continue;
        }
        let own = reader.paths(k);
        let mut add = |text: &str| {
            let of_modules = |n: &String| names.contains_key(n.as_str());
            named.extend(roots(text).filter(of_modules));
        };
        match &m.text {
            Some(text) if !own.is_empty() => add(&text.verilog),
            Some(_) => {}
            None => {
                let texts = m.logic.all().map(|p| m.text_of(&p.parts));
                texts.for_each(|text| add(&text));
            }
        }
        named.extend(own.iter().cloned());
    }
    Netlist {
        paths: named,
        directions: HashMap::new(),
        modules: Slots::new(modules),
        shared: written.shared(),
        diagnostics,
        names,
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

/// The functions and tasks of packages and of the compilation unit.
fn functions(lib: &Library) -> HashSet<String> {
    let packages = lib.definitions.iter();
    let packages = packages.filter(|d| d.kind == DefKind::Package);
    let nodes = packages.flat_map(|d| d.node.children());
    let nodes = nodes.chain(lib.unit_items());
    let functions = nodes.filter(|n| is_function(n.kind()));
    functions.filter_map(|n| ast::name_of(&n)).collect()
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

/// Whether values of the type are bits, which every vector can be assigned to.
/// An enum without a name is written as a vector.
fn is_vector(ty: &Ty) -> bool {
    let structure = !matches!(ty.base, Base::Struct | Base::Union) || is_packed(ty);
    let is_named = ty.name.is_some() || elem_name(ty).is_some();
    ty.is_integral()
        && (ty.base != Base::Enum || !is_named)
        && ty.unpacked.is_empty()
        && ty.width() > 0
        && structure
}

/// The range of a net that is declared as `ty`, or `None` when the type has
/// more to it than one range.
fn plain_range(ty: &Ty) -> Option<Option<(i64, i64)>> {
    match ty.packed.as_slice() {
        [] if ty.width() == 1 => Some(None),
        [] if ty.base == Base::Enum => Some(Some((i64::from(ty.width()) - 1, 0))),
        [range] if ty.elem_width == 1 && ty.members.is_empty() => Some(Some(*range)),
        _ => None,
    }
}

/// Whether a strength or a delay is part of the assignments in `node`.
fn is_timed(node: &SyntaxNode) -> bool {
    let timed = |k| matches!(k, SyntaxKind::Strength | SyntaxKind::DelayControl);
    node.children().any(|c| timed(c.kind()))
}

/// An instance whose signals are nets of a module, as far as they are any.
struct Scope {
    id: elab::InstanceId,
    nets: Vec<Option<NetId>>,
}

/// A port that is connected to more than bits of nets, which a net of its own
/// has to take the place of.
struct Computed<'a> {
    connection: &'a Connection,
    /// The first bit in those of the instance.
    start: usize,
    width: usize,
    /// The type of the port, unless it takes any vector.
    ty: Option<&'a Ty>,
}

struct Reader<'a> {
    design: &'a Design,
    lib: &'a Library,
    module_of: &'a dyn Fn(elab::InstanceId) -> Option<ModuleId>,
    modules: &'a [(Arc<str>, elab::InstanceId)],
    /// Functions and tasks that every module can call.
    functions: HashSet<String>,
    /// For each module what [`Reader::paths`] gives.
    paths: Vec<OnceCell<Vec<String>>>,
}

impl Reader<'_> {
    /// The names on each path into another instance that a module writes, and
    /// the functions of an instance above that it calls.
    fn paths(&self, module: usize) -> &[String] {
        let (Some(found), Some(&(_, id))) = (self.paths.get(module), self.modules.get(module))
        else {
            return &[];
        };
        found.get_or_init(|| self.find_paths(id))
    }

    fn find_paths(&self, id: elab::InstanceId) -> Vec<String> {
        let inst = &self.design[id];
        let last = |n: &str| n.rsplit('.').next().unwrap_or(n).to_string();
        let children = inst.children.iter().map(|&c| &self.design[c]);
        let interfaces = children.filter(|c| c.kind == InstanceKind::Interface);
        let own: HashSet<String> = inst
            .signals
            .iter()
            .map(|s| last(&s.name))
            .chain(interfaces.map(|c| last(c.name.split('[').next().unwrap_or(&c.name))))
            .chain(interface_ports(inst).iter().map(|p| p.port.clone()))
            .chain(inst.params.iter().map(|p| p.name.clone()))
            .collect();
        let decl = self.lib.find(&inst.definition).map(|d| d.node.clone());
        let nodes = decl.iter().flat_map(|d| d.descendants());
        let own_functions = nodes.filter(|n| is_function(n.kind()));
        let own_functions: HashSet<String> =
            own_functions.filter_map(|n| ast::name_of(&n)).collect();
        let nodes = decl.into_iter().flat_map(|d| d.descendants());
        let names = nodes.filter_map(|n| match n.kind() {
            SyntaxKind::MemberExpr => {
                let root = root(&n);
                let outside = root.as_ref().is_none_or(|name| !own.contains(name));
                outside.then(|| root.into_iter().chain(ast::name_of(&n)).collect())
            }
            SyntaxKind::CallExpr | SyntaxKind::ExprStmt => {
                let called = n
                    .first_child()
                    .filter(|c| c.kind() == SyntaxKind::NameExpr)?;
                let called = <[String; 1]>::try_from(ast::path_segments(&called)).ok()?;
                let known = |n: &String| own_functions.contains(n) || self.functions.contains(n);
                (!known(&called[0])).then(|| called.to_vec())
            }
            _ => None,
        });
        names.collect::<Vec<Vec<String>>>().concat()
    }

    /// Whether text can name what is inside a module, which then has to stay
    /// as it is written.
    fn has_paths(&self) -> bool {
        (0..self.modules.len()).any(|k| !self.paths(k).is_empty())
    }

    /// What `c` is an instance of.
    fn cell(&self, c: elab::InstanceId) -> Option<Cell> {
        let child = &self.design[c];
        match child.kind {
            InstanceKind::Blackbox => Some(Cell::Undefined(child.definition.as_str().into())),
            _ => (self.module_of)(c).map(Cell::Module),
        }
    }

    fn as_text(&self, id: elab::InstanceId, name: &Arc<str>, verilog: String) -> Module {
        let inst = &self.design[id];
        let ports = inst.ports.iter().map(|p| Port {
            name: p.name.as_str().into(),
            direction: p.direction,
            width: p.ty.as_ref().map_or(0, total_width),
            net: None,
            is_vector: p.ty.as_ref().is_some_and(is_vector),
        });
        let text = Text {
            verilog,
            cells: inst.children.iter().filter_map(|&c| self.cell(c)).collect(),
            is_interface: inst.kind == InstanceKind::Interface,
        };
        Module {
            attributes: attributes(&inst.module_attributes),
            ports: ports.collect(),
            text: Some(text),
            ..Module::new(name.clone())
        }
    }

    /// The module as nets and instances, unless it does more than connect them.
    fn structure(&self, name: &Arc<str>, id: elab::InstanceId) -> Option<Module> {
        let inst = &self.design[id];
        self.is_connections(id)?;
        let mut m = Module {
            attributes: attributes(&inst.module_attributes),
            ..Module::new(name.clone())
        };
        for s in inst.signals.iter() {
            let range = plain_range(&s.ty);
            let is_wire = is_vector(&s.ty) && s.ty.four_state;
            if !is_wire || range.is_none() && self.has_paths() {
                return None;
            }
            m.push_net(Net {
                name: s.name.as_str().into(),
                width: s.ty.width(),
                range: range.unwrap_or(Some((i64::from(s.ty.width()) - 1, 0))),
                signed: s.ty.signed,
                attributes: attributes(&s.attributes),
                declared: None,
            });
        }
        let nets = 0..inst.signals.len();
        let scope = Scope {
            id,
            nets: nets.map(|k| Some(NetId::new(k))).collect(),
        };
        self.push_ports(&mut m, id)?;
        let (mut assigns, gates) = self.items(&scope)?;
        let arrays = cell_arrays(self.design, id);
        let leftmost = arrays
            .iter()
            .filter(|(_, place, count)| place + 1 == *count);
        let counts: HashMap<_, _> = leftmost.map(|&(c, _, count)| (c, count)).collect();
        let mut children = inst.children.as_slice();
        while let Some(first) = children.first() {
            let count = counts.get(first).map_or(1, |&n| n as usize);
            let (group, rest) = children.split_at_checked(count)?;
            children = rest;
            for child in self.instances(&scope, group, &mut assigns)? {
                if m.net(&child.name).is_some() {
                    return None;
                }
                m.push_instance(child);
            }
        }
        m.push_gates(gates)?;
        for a in assigns {
            m.push_assign(a.target, a.value);
        }
        m.uses.iter_mut().for_each(Vec::shrink_to_fit);
        Some(m)
    }

    fn push_ports(&self, m: &mut Module, id: elab::InstanceId) -> Option<()> {
        for p in self.design[id].ports.iter() {
            let net = m.net(&p.name)?;
            m.push_port(Port {
                name: p.name.as_str().into(),
                direction: p.direction,
                width: m[net].width,
                net: Some(net),
                is_vector: p.ty.as_ref().is_some_and(is_vector),
            });
        }
        Some(())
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
        if !plain || !inst.params.is_empty() && self.has_paths() {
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
    fn items(&self, scope: &Scope) -> Option<(Vec<Assign>, Vec<Instance>)> {
        let inst = &self.design[scope.id];
        let (mut assigns, mut gates) = (Vec::new(), Vec::new());
        let mut processes = inst.processes.iter();
        for item in items(inst) {
            let node = item.node(self.lib)?;
            let count = match node.kind() {
                SyntaxKind::Instantiation => {
                    let mut hier = ast::children(&node, SyntaxKind::HierInstance);
                    let array = hier.any(|h| ast::child(&h, SyntaxKind::UnpackedDim).is_some());
                    let known = || {
                        let cell = ast::child(&node, SyntaxKind::TypeName)?;
                        self.lib.find(&ast::path_segments(&cell).pop()?)
                    };
                    if array && known().is_some() && self.has_paths() {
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
                SyntaxKind::GateInstantiation => {
                    gates.extend(self.gates(scope, item, &node, &mut processes)?);
                    0
                }
                _ => return None,
            };
            for _ in 0..count {
                assigns.push(self.assign(scope, &processes.next()?.body)?);
            }
        }
        processes.next().is_none().then_some((assigns, gates))
    }

    /// The built-in gates that the item at `node` instantiates.
    fn gates<'p>(
        &self,
        scope: &Scope,
        item: &elab::internal::Item,
        node: &SyntaxNode,
        processes: &mut impl Iterator<Item = &'p Process>,
    ) -> Option<Vec<Instance>> {
        let kind = Gate::named(ast::first_token(node)?.text()).filter(|_| !is_timed(node))?;
        let attributes = literal_attributes(node)?;
        let mut gates = Vec::new();
        for g in ast::children(node, SyntaxKind::GateInstance) {
            let name = ast::name_of(&g).unwrap_or_default();
            let name = match item.scope.as_str() {
                scope if scope.is_empty() || name.is_empty() => name,
                scope => format!("{scope}.{name}"),
            };
            let mut gate = self.gate(scope, kind, &g, name, processes)?;
            gate.attributes.clone_from(&attributes);
            gates.push(gate);
        }
        Some(gates)
    }

    /// The gate at `node`, which `processes` go on with: one for each output.
    fn gate<'p>(
        &self,
        scope: &Scope,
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
        let one = |e: &Expr| <[NetBit; 1]>::try_from(self.bits(scope, e)?).ok();
        let (mut bits, mut inputs) = (Vec::new(), Vec::new());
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
            bits.push(match output {
                NetBit::Net(..) => output,
                _ => NetBit::Open,
            });
            if k == 0 {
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
            }
        }
        bits.extend(inputs);
        Some(gate(kind, name.into(), bits))
    }

    fn assign(&self, scope: &Scope, body: &Stmt) -> Option<Assign> {
        let Stmt::Assign { lhs, rhs, .. } = body else {
            return None;
        };
        let mut target = Vec::new();
        for e in lhs.iter().rev() {
            target.extend(self.bits(scope, e)?);
        }
        let value = extended(self.bits(scope, rhs)?, target.len(), rhs.signed);
        // A constant is a target outside its net.
        let pairs = target.into_iter().zip(value);
        let (target, value) = pairs.filter(|(t, _)| matches!(t, NetBit::Net(..))).unzip();
        Some(Assign { target, value })
    }

    /// The instances that one instantiation makes: `group` are the elements of
    /// an array, the leftmost first, or a single one.
    fn instances(
        &self,
        scope: &Scope,
        group: &[elab::InstanceId],
        assigns: &mut Vec<Assign>,
    ) -> Option<Vec<Instance>> {
        let first = &self.design[*group.first()?];
        if group.len() > 1 && first.kind == InstanceKind::Blackbox {
            let wide = |c: &Connection| c.expr.as_ref().is_some_and(|e| e.width > 1);
            // LRM 23.3.3.5: whether the elements split a connection depends on
            // the width of the port, which is unknown.
            if first.connections.iter().any(wide) || self.has_paths() {
                return Some(vec![self.cell_array(scope, group)?]);
            }
        }
        let one = |&c| self.instance(scope, c, assigns, None);
        group.iter().map(one).collect()
    }

    /// An array of a cell that the design does not define.
    fn cell_array(&self, scope: &Scope, group: &[elab::InstanceId]) -> Option<Instance> {
        let (first, last) = (*group.first()?, *group.last()?);
        let place = |c| {
            let path = path_below(self.design, c, scope.id).strip_suffix(']')?;
            let (name, index) = path.rsplit_once('[')?;
            Some((name, index.parse::<i64>().ok()?))
        };
        let ((name, left), (other, right)) = (place(first)?, place(last)?);
        let of_first = &self.design[first];
        let same = |c: &elab::InstanceId| {
            let c = &self.design[*c];
            c.params == of_first.params && c.attributes == of_first.attributes
        };
        let one_range = name == other && left.abs_diff(right) + 1 == group.len() as u64;
        if !one_range || !group.iter().all(same) {
            return None;
        }
        let instance = self.instance(scope, first, &mut Vec::new(), None)?;
        Some(Instance {
            name: name.into(),
            range: Some(Box::new((left, right))),
            ..instance
        })
    }

    /// The child `c` of the scope. What an output drives beyond its width
    /// becomes an assignment. Without a list for them, there is no instance
    /// when an input is computed.
    fn instance<'s>(
        &'s self,
        scope: &Scope,
        c: elab::InstanceId,
        assigns: &mut Vec<Assign>,
        mut computed: Option<&mut Vec<Computed<'s>>>,
    ) -> Option<Instance> {
        let child = &self.design[c];
        if child.kind == InstanceKind::Interface {
            return None;
        }
        let cell = self.cell(c)?;
        let known = child.kind == InstanceKind::Module;
        let mut pins = Vec::new();
        let mut all = Vec::new();
        for (conn, port, _) in connected(child) {
            let found = conn.expr.as_ref().map(|e| (e, self.bits(scope, e)));
            let start = all.len();
            let mut compute = |width: usize, ty: Option<&'s Ty>| {
                computed.as_mut()?.push(Computed {
                    connection: conn,
                    start,
                    width,
                    ty,
                });
                Some(vec![NetBit::Open; width])
            };
            let bits = if known {
                let port = port?;
                let ty = port.ty.as_ref()?;
                let any = is_vector(ty);
                if !any && dimensions(ty).is_none() {
                    return None;
                }
                let width = total_width(ty) as usize;
                match (port.direction, found) {
                    (Direction::In | Direction::Out | Direction::InOut, None) => {
                        vec![NetBit::Open; width]
                    }
                    (Direction::In, Some((e, Some(bits)))) if any => {
                        extended(bits, width, e.signed)
                    }
                    (_, Some((_, Some(bits)))) if !any && self.is_object(scope, &bits, ty) => bits,
                    (Direction::In, Some(_)) => compute(width, (!any).then_some(ty))?,
                    (Direction::InOut, Some((_, Some(mut bits)))) if any => {
                        bits.resize(width, NetBit::Open);
                        bits
                    }
                    (Direction::Out, Some((_, Some(mut bits)))) if ty.unpacked.is_empty() => {
                        let above = bits.split_off(width.min(bits.len()));
                        if !above.is_empty() {
                            assigns.push(above_port(&bits, above, ty.signed));
                        }
                        bits.resize(width, NetBit::Open);
                        let outside = |b: &&mut NetBit| matches!(b, NetBit::Const(_));
                        let outside = bits.iter_mut().filter(outside);
                        outside.for_each(|b| *b = NetBit::Open);
                        bits
                    }
                    _ => return None,
                }
            } else {
                match found {
                    None => Vec::new(),
                    Some((_, Some(bits))) => bits,
                    Some((e, None)) => compute(input_width(e)?, None)?,
                }
            };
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
            name: path_below(self.design, c, scope.id).into(),
            range: None,
            cell,
            parameters: parameters.collect(),
            attributes: attributes(&child.attributes),
            pins,
            bits: all,
        })
    }

    /// Whether `bits` are a whole net of the type `ty`.
    fn is_object(&self, scope: &Scope, bits: &[NetBit], ty: &Ty) -> bool {
        let Some(NetBit::Net(net, 0)) = bits.first() else {
            return false;
        };
        let whole = (0..).zip(bits).all(|(k, b)| *b == NetBit::Net(*net, k));
        let signal = scope.nets.iter().position(|n| *n == Some(*net));
        let signal = signal.and_then(|k| self.design[scope.id].signals.get(k));
        signal.is_some_and(|s| {
            whole
                && total_width(&s.ty) as usize == bits.len()
                && s.ty.base == ty.base
                && s.ty.name == ty.name
                && s.ty.unpacked.len() == ty.unpacked.len()
        })
    }

    /// The bits of `e`, the lowest first, or `None` when it computes them.
    fn bits(&self, scope: &Scope, e: &Expr) -> Option<Vec<NetBit>> {
        let nothing = NetBit::Const(Bit::X);
        let bits: Vec<NetBit> = match &e.kind {
            ExprKind::Const(v) => (0..e.width).map(|i| NetBit::Const(v.get(i))).collect(),
            ExprKind::Signal { signal, lsb, .. } => {
                let own = self.design[scope.id].signals.get(signal.index());
                let own = own.filter(|_| signal.instance() == scope.id)?;
                let width = total_width(&own.ty);
                let net = (*scope.nets.get(signal.index())?)?;
                let bit = |i| match i < width {
                    true => NetBit::Net(net, i),
                    false => nothing,
                };
                (0..e.width).map(|i| bit(lsb.saturating_add(i))).collect()
            }
            ExprKind::Slice { base, lsb, .. } => {
                let base = self.bits(scope, base)?;
                let bit = |i: u32| base.get(lsb.saturating_add(i) as usize).copied();
                (0..e.width).map(|i| bit(i).unwrap_or(nothing)).collect()
            }
            ExprKind::Concat(parts) => {
                let mut bits = Vec::new();
                for p in parts.iter().rev() {
                    bits.extend(self.bits(scope, p)?);
                }
                bits
            }
            ExprKind::Replicate(n, e) => self.bits(scope, e)?.repeat(*n as usize),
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
        range: None,
        cell: Cell::Gate(kind),
        parameters: Vec::new(),
        attributes: Vec::new(),
        pins: (0..count).map(pin).collect(),
        bits,
    }
}

impl Module {
    /// Adds gates, those with an empty name under a new one.
    fn push_gates(&mut self, gates: Vec<Instance>) -> Option<()> {
        let mut unnamed = 0;
        for mut gate in gates {
            while gate.name.is_empty() {
                unnamed += 1;
                let name = format!("gate_{unnamed}");
                if !self.is_taken(&name) {
                    gate.name = name.into();
                }
            }
            if self.net(&gate.name).is_some() || self.instance(&gate.name).is_some() {
                return None;
            }
            self.push_instance(gate);
        }
        Some(())
    }
}

/// The dimensions of a type down to a bit, the outermost first, and how many of
/// them are unpacked. `None` when its values are more than bits.
fn dimensions(ty: &Ty) -> Option<(Vec<(i64, i64)>, usize)> {
    let packed = !matches!(ty.base, Base::Struct | Base::Union) || is_packed(ty);
    if !ty.is_integral() || !packed || is_resizable(ty) {
        return None;
    }
    let element = (ty.elem_width > 1).then(|| (i64::from(ty.elem_width) - 1, 0));
    let all = ty.unpacked.iter().chain(&ty.packed).copied().chain(element);
    let all: Vec<(i64, i64)> = all.collect();
    let size = |(l, r): &(i64, i64)| l.abs_diff(*r).saturating_add(1);
    let bits = all.iter().map(size).fold(1, u64::saturating_mul);
    let width = total_width(ty);
    (width > 0 && bits == u64::from(width)).then_some((all, ty.unpacked.len()))
}

/// The width of an expression at a pin that must be an input, as nothing can
/// drive it.
fn input_width(e: &Expr) -> Option<usize> {
    let mut known = !matches!(e.kind, ExprKind::Dynamic { .. } | ExprKind::Select { .. });
    e.visit(&mut |e| known &= !matches!(e.kind, ExprKind::Opaque(_)));
    (known && e.width > 0).then_some(e.width as usize)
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
