// SPDX-License-Identifier: Apache-2.0
//! What the elaborated Verilog cannot say: a type of another module, which
//! a type parameter brings in, has no name to write.

use std::collections::HashSet;

use verilox_diag::{Code, Diagnostic};
use verilox_elab::internal::{is_packed, items};
use verilox_elab::ir::{Expr, ExprKind};
use verilox_elab::{Base, Design, Direction, Instance, Ty};
use verilox_hir::internal as ast;
use verilox_hir::Library;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab_emit::{module_types, Types};
use crate::names::{ItemNames, Known};

fn report(out: &mut Vec<Diagnostic>, span: Span, message: String) {
    out.push(Diagnostic::new(Code::EmitUnsupported, span, message));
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
        SyntaxKind::SelectExpr => {
            object_type(&ast::exprs(e).into_iter().next()?, inst, names, types)
        }
        SyntaxKind::MemberExpr => {
            let base = ast::exprs(e).into_iter().next()?;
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
            let object = ast::exprs(&e).into_iter().next();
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
