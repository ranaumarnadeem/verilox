// SPDX-License-Identifier: Apache-2.0
//! What the elaborated Verilog cannot say: a type of another module, which
//! a type parameter brings in, has no name to write.

use std::collections::{HashMap, HashSet};

use verilox_diag::{Code, Diagnostic};
use verilox_elab::internal::{inner_name, is_packed, items, joined};
use verilox_elab::ir::{Expr, ExprKind, Stmt};
use verilox_elab::{
    Base, Design, Direction, Instance, InstanceId, InstanceKind, ParamValue, Port, SignalId,
    SignalKind, Ty,
};
use verilox_hir::internal as ast;
use verilox_hir::Library;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab_emit::{keyword_type, module_types, Types};
use crate::names::{ItemNames, Known};

fn report(out: &mut Vec<Diagnostic>, span: Span, message: String) {
    out.push(Diagnostic::new(Code::EmitUnsupported, span, message));
}

/// Whether constants of the type are bits that a member has no value in.
fn loses_members(ty: &Ty) -> bool {
    let lost = |t: &Ty| t.is_real() || t.is_string() || loses_members(t);
    ty.members.iter().any(|m| lost(&m.ty))
}

fn enum_width(ty: &Ty) -> Option<u32> {
    let (_, first) = ty.enum_values.first().filter(|_| ty.base == Base::Enum)?;
    Some(first.width()).filter(|w| *w > 0)
}

/// Whether bits `lsb..lsb + width` of a value of type `ty`, or of an array
/// of it, are written with an enum type.
fn enum_at(ty: &Ty, lsb: i64, width: u32, named: bool, types: &Types) -> bool {
    let named = named || types.names(ty);
    if let Some(w) = enum_width(ty) {
        return named && width.is_multiple_of(w) && lsb.rem_euclid(i64::from(w)) == 0;
    }
    if ty.elem_width == 0 {
        return false;
    }
    let at = lsb.rem_euclid(i64::from(ty.elem_width));
    ty.members.iter().any(|m| {
        let at = at - i64::from(m.offset);
        (0..i64::from(m.ty.width())).contains(&at) && enum_at(&m.ty, at, width, named, types)
    })
}

/// Whether the object that `e` selects is written with an enum type.
fn is_enum_object(design: &Design, e: &Expr, types: &Types) -> bool {
    let (signal, lsb) = match &e.kind {
        ExprKind::Signal { signal, lsb, .. } => (signal, i64::from(*lsb)),
        ExprKind::Dynamic { signal, bias, .. } => (signal, *bias),
        _ => return false,
    };
    let signals = &design[signal.instance()].signals;
    signals
        .get(signal.index())
        .is_some_and(|s| enum_at(&s.ty, lsb, e.width, false, &types.around(&s.name)))
}

/// LRM 23.3.3.2: whether `e` can be connected to an `inout` port.
fn is_net(design: &Design, e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Signal { signal, .. } | ExprKind::Dynamic { signal, .. } => {
            let found = design[signal.instance()].signals.get(signal.index());
            found.is_some_and(|s| s.kind == SignalKind::Net)
        }
        ExprKind::Slice { base, .. } | ExprKind::Select { base, .. } => is_net(design, base),
        ExprKind::Concat(parts) => parts.iter().all(|e| is_net(design, e)),
        _ => false,
    }
}

/// Ports of the instances in `inst` written with a type that their
/// connection does not accept.
pub(crate) fn connections(
    design: &Design,
    lib: &Library,
    inst: &Instance,
    types: &Types,
    out: &mut Vec<Diagnostic>,
) {
    for &c in &inst.children {
        let child = &design[design[c].module.unwrap_or(c)];
        let decl = lib.find(&child.definition).map(|d| &d.node);
        let names = module_types(decl, &child.params);
        let none = HashSet::new();
        let own = Types::new(&child.definition, &names, &none);
        for conn in &design[c].connections {
            let port = child.port(&conn.port);
            let both = port.is_some_and(|p| p.direction == Direction::InOut);
            let more = |e: &Expr| !joined(child).is_empty() && !is_net(design, e);
            if both && conn.expr.as_ref().is_some_and(more) {
                let message = format!(
                    "port '{}' of '{}' has several directions and is connected to more than nets",
                    conn.port, child.definition
                );
                report(out, conn.span, message);
            }
            let Some((port, ty)) = port.and_then(|p| Some((p, p.ty.as_ref()?))) else {
                continue;
            };
            let Some(expr) = conn.expr.as_ref().filter(|_| !own.names(ty)) else {
                continue;
            };
            let array = !ty.unpacked.is_empty();
            let drives = matches!(port.direction, Direction::Out | Direction::InOut);
            let what = match ty.base {
                Base::Struct | Base::Union if !is_packed(ty) => "an unpacked structure",
                Base::Enum if (array || drives) && is_enum_object(design, expr, types) => "an enum",
                _ => continue,
            };
            let message = format!(
                "port '{}' has the type of {what} that '{}' does not declare",
                port.name, child.definition
            );
            report(out, conn.span, message);
        }
    }
}

/// Ports with the name of something in the module that is no signal, which
/// ports that stand for an expression can have (LRM 23.2.2.1).
pub(crate) fn ports(
    inst: &Instance,
    known: &Known,
    declared: impl FnOnce() -> HashSet<String>,
    out: &mut Vec<Diagnostic>,
) {
    let ports = inst.ports.iter();
    let ports: Vec<&Port> = ports
        .filter(|p| inner_name(inst, &p.name) != p.name)
        .collect();
    if ports.is_empty() {
        return;
    }
    let declared = declared();
    let taken = |p: &&&Port| declared.contains(&p.name) || known.children.contains_key(&p.name);
    for port in ports.iter().filter(taken) {
        let (name, module) = (&port.name, &inst.definition);
        let message = format!("port '{name}' has the name of something else in '{module}'");
        report(out, port.span, message);
    }
}

/// Instances in generate blocks whose path is also the name of a signal, which
/// an escaped identifier can have (LRM 5.6.1).
pub(crate) fn paths(lib: &Library, inst: &Instance, known: &Known, out: &mut Vec<Diagnostic>) {
    for item in items(inst).iter().filter(|i| !i.scope.is_empty()) {
        let node = item.node(lib);
        let Some(node) = node.filter(|n| n.kind() == SyntaxKind::Instantiation) else {
            continue;
        };
        for h in ast::children(&node, SyntaxKind::HierInstance) {
            let path = ast::name_of(&h).map(|n| format!("{}.{n}", item.scope));
            if let Some(path) = path.filter(|p| known.objects.contains(p)) {
                let message = format!("instance '{path}' has the name of a signal");
                report(out, lib.span(&h).unwrap_or(inst.span), message);
            }
        }
    }
}

/// Instance arrays whose elements are different modules, as a defparam of one
/// element makes them.
pub(crate) fn arrays(
    lib: &Library,
    inst: &Instance,
    known: &Known,
    names: &HashMap<InstanceId, String>,
    design: &Design,
    out: &mut Vec<Diagnostic>,
) {
    for item in items(inst) {
        let node = item.node(lib);
        let Some(node) = node.filter(|n| n.kind() == SyntaxKind::Instantiation) else {
            continue;
        };
        for h in ast::children(&node, SyntaxKind::HierInstance) {
            let name =
                ast::name_of(&h).filter(|_| ast::child(&h, SyntaxKind::UnpackedDim).is_some());
            let Some(name) = name else { continue };
            let path = match item.scope.as_str() {
                "" => name.clone(),
                scope => format!("{scope}.{name}"),
            };
            let module = |id: InstanceId| {
                let params = design[id].params.iter().map(|p| p.value.display());
                (names.get(&id), params.collect::<Vec<_>>())
            };
            let mut elements = known.elements(&path);
            let Some(first) = elements.next() else {
                continue;
            };
            if elements.any(|id| module(id) != module(first)) {
                let message = format!("elements of instance array '{name}' differ in parameters");
                report(out, design[first].span, message);
            }
        }
    }
}

fn assigns<'s>(s: &'s Stmt, f: &mut impl FnMut(&'s [Expr], &'s Expr)) {
    match s {
        Stmt::Assign { lhs, rhs, .. } => f(lhs, rhs),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            assigns(then_branch, f);
            if let Some(e) = else_branch {
                assigns(e, f);
            }
        }
        Stmt::Case { items, default, .. } => {
            items.iter().for_each(|i| assigns(&i.body, f));
            if let Some(d) = default {
                assigns(d, f);
            }
        }
        Stmt::Block(v) => v.iter().for_each(|s| assigns(s, f)),
        Stmt::Loop { body, .. } => assigns(body, f),
        _ => {}
    }
}

/// The signals that a value is copied from.
fn sources<'e>(e: &'e Expr, out: &mut Vec<(SignalId, &'e Expr)>) {
    match &e.kind {
        ExprKind::Signal { signal, .. } | ExprKind::Dynamic { signal, .. } => {
            out.push((*signal, e));
        }
        ExprKind::Cond(_, a, b) => {
            sources(a, out);
            sources(b, out);
        }
        _ => {}
    }
}

/// Signals of a type that is not written, and assignments whose value has a
/// type that is written differently from the type of the target.
pub(crate) fn copies(
    design: &Design,
    lib: &Library,
    inst: &Instance,
    types: &Types,
    out: &mut Vec<Diagnostic>,
) {
    for p in &inst.params {
        let ParamValue::Value(_, ty) = &p.value else {
            continue;
        };
        if loses_members(ty) {
            let message = format!(
                "'{}' has a real or string member, whose value is not kept",
                p.name
            );
            report(out, p.span, message);
        }
    }
    for s in &inst.signals {
        let written = keyword_type(&s.ty).is_some() || types.around(&s.name).names(&s.ty);
        if s.ty.base == Base::Other && !written {
            let message = format!("'{}' has a type that has no name in this module", s.name);
            report(out, s.span, message);
        }
        if !types.around(&s.name).keeps_signs(&s.ty) {
            let message = format!(
                "'{}' has elements of a signed type that has no name in this module",
                s.name
            );
            report(out, s.span, message);
        }
    }
    let mut found = |lhs: &[Expr], rhs: &Expr| {
        let [target] = lhs else { return };
        let ExprKind::Signal { signal: to, .. } = &target.kind else {
            return;
        };
        let signal = |id: SignalId| design[id.instance()].signals.get(id.index());
        let Some(to_signal) = signal(*to) else { return };
        let mut from = Vec::new();
        sources(rhs, &mut from);
        for (id, e) in from {
            let Some(s) = signal(id).filter(|_| id != *to) else {
                continue;
            };
            let owner = &design[id.instance()];
            let unnamed_struct = |s: &verilox_elab::Signal| {
                matches!(s.ty.base, Base::Struct | Base::Union)
                    && !is_packed(&s.ty)
                    && !types.around(&s.name).names(&s.ty)
            };
            if unnamed_struct(s) && unnamed_struct(to_signal) {
                let message = format!(
                    "'{}' and '{}' have an unpacked structure type without a name",
                    to_signal.name, s.name
                );
                report(out, e.span, message);
            } else if owner.kind == InstanceKind::Interface
                && enum_width(&s.ty).is_some()
                && is_enum_object(design, target, types)
            {
                let decl = lib.find(&owner.definition).map(|d| &d.node);
                let names = module_types(decl, &owner.params);
                let none = HashSet::new();
                if !Types::new(&owner.definition, &names, &none).names(&s.ty) {
                    let message = format!(
                        "'{}' has the type of an enum that '{}' does not declare",
                        s.name, owner.definition
                    );
                    report(out, e.span, message);
                }
            }
        }
    };
    for p in &inst.processes {
        assigns(&p.body, &mut found);
    }
}

/// The type of an object, and whether it is written by a name.
fn object_type<'a>(
    e: &SyntaxNode,
    inst: &'a Instance,
    names: &ItemNames,
    types: &Types,
) -> Option<(&'a Ty, bool)> {
    match e.kind() {
        SyntaxKind::NameExpr => {
            let path = ast::path_segments(e);
            let [name] = path.as_slice() else {
                return None;
            };
            let full = names.object(name).unwrap_or_else(|| name.clone());
            let s = inst.signal(&full)?;
            Some((&s.ty, types.around(&s.name).names(&s.ty)))
        }
        SyntaxKind::SelectExpr => object_type(&ast::first_expr(e)?, inst, names, types),
        SyntaxKind::MemberExpr => {
            let base = ast::first_expr(e)?;
            let (ty, named) = object_type(&base, inst, names, types)?;
            let member = ast::name_of(e)?;
            let m = ty.members.iter().find(|m| m.name == member)?;
            Some((&m.ty, named || types.names(&m.ty)))
        }
        _ => None,
    }
}

/// Calls of enum methods (LRM 6.19.5) on objects written without their enum
/// type.
pub(crate) fn enum_methods(
    lib: &Library,
    inst: &Instance,
    known: &Known,
    types: &Types,
    out: &mut Vec<Diagnostic>,
) {
    for item in items(inst) {
        let Some(node) = item.node(lib) else {
            continue;
        };
        let names = ItemNames::new(known, item, &node, types);
        for e in node.descendants() {
            if e.kind() != SyntaxKind::MemberExpr {
                continue;
            }
            let Some(method) = ast::name_of(&e).filter(|m| {
                matches!(
                    m.as_str(),
                    "first" | "last" | "num" | "next" | "prev" | "name"
                )
            }) else {
                continue;
            };
            let object = ast::first_expr(&e);
            let ty = object.and_then(|o| object_type(&o, inst, &names, types));
            if ty.is_some_and(|(ty, named)| ty.base == Base::Enum && !named) {
                let message =
                    format!("enum method '{method}' on a type that has no name in this module");
                if let Some(span) = lib.span(&e) {
                    report(out, span, message);
                }
            }
        }
    }
}
