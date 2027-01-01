// SPDX-License-Identifier: Apache-2.0
use std::collections::HashMap;
use std::rc::Rc;

use verilox_const::{Bit, LogicVec, MAX_WIDTH};
use verilox_diag::Code;
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab::{truth, Conn, DeclFrom, Elab, Near};
use crate::eval::{is_assign_op, is_structure, real_function, select_elem, stream_parts, CastTo};
use crate::inline::{body_items, types_argument};
use crate::internal::connected;
use crate::ir::{Expr, ExprKind, ProcessKind, SignalId, Stmt};
use crate::lower::{flatten, is_relation, pull_name, takes_type, total_width};
use crate::pattern::values;
use crate::scope::{Elements, Env, Frame, FrameId, ItemUse, Sym};
use crate::ty::{dim_size, same_values, Base, Ty, Value};
use crate::{Direction, InstanceId, InstanceKind, Port, SignalKind};

/// The bits an expression needs; those of a constant depend on its value.
enum Need {
    Const,
    Bits(Option<u32>),
}

/// What a name or hierarchical reference denotes.
pub(crate) enum Res {
    /// A constant, or part of one without its value.
    Const(Option<(Rc<Value>, Rc<Ty>)>),
    Type,
    Func,
    Signal {
        ty: Rc<Ty>,
        dir: Option<(Direction, String)>,
        id: Option<SignalId>,
    },
    Instance(InstanceId, Option<String>),
    /// Here and below, `via` is the instance whose module they were found in.
    InstArray {
        elements: Elements,
        modport: Option<String>,
        via: Option<InstanceId>,
    },
    Block(FrameId, Option<InstanceId>),
    Blocks(Rc<Vec<(i64, FrameId, String)>>, Option<InstanceId>),
    Missing(String),
    /// The named blocks at a path in the procedures of an instance.
    Blocked(InstanceId, String),
    /// Resolved to something whose members are not checked.
    Opaque,
}

/// Bits of a value of type `ty` with all its elements.
fn total_bits(ty: &Ty) -> u64 {
    let sizes = ty.unpacked_sizes();
    let bits = u64::from(ty.width());
    sizes.iter().fold(bits, |b, &n| b.saturating_mul(n.into()))
}

/// A scope holding pattern variables.
fn push_names(env: &mut Env, names: Vec<(String, Ty)>) {
    let mut frame = Frame::default();
    for (n, ty) in names {
        let ty = Rc::new(ty);
        frame.names.insert(n, Sym::Signal { ty, id: None });
    }
    env.locals.push(frame);
}

/// The bits an assignment target writes, by its longest static prefix
/// (LRM 6.5): a run-time select writes all of the signal.
fn written(e: &Expr, width: &impl Fn(SignalId) -> u32) -> Option<(SignalId, u32, u32)> {
    match &e.kind {
        ExprKind::Signal { signal, lsb } => Some((*signal, *lsb, e.width)),
        ExprKind::Dynamic { signal, .. } => Some((*signal, 0, width(*signal))),
        ExprKind::Slice { base, lsb } => {
            let (s, l, _) = written(base, width)?;
            Some((s, l.saturating_add(*lsb), e.width))
        }
        ExprKind::Select { base, .. } => written(base, width),
        _ => None,
    }
}

fn targets<'s>(s: &'s Stmt, out: &mut Vec<(&'s Expr, verilox_span::Span)>) {
    match s {
        Stmt::Assign { lhs, span, .. } => out.extend(lhs.iter().map(|e| (e, *span))),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => {
            targets(then_branch, out);
            if let Some(e) = else_branch {
                targets(e, out);
            }
        }
        Stmt::Case { items, default, .. } => {
            for i in items {
                targets(&i.body, out);
            }
            if let Some(d) = default {
                targets(d, out);
            }
        }
        Stmt::Block(v) => v.iter().for_each(|s| targets(s, out)),
        Stmt::Loop { body, .. } => targets(body, out),
        Stmt::Call(..) | Stmt::Return(_) | Stmt::Null => {}
    }
}

/// Whether `e` is a constant with its size, such as `16'd100`.
fn is_sized_literal(e: &SyntaxNode) -> bool {
    if e.kind() == SyntaxKind::ParenExpr {
        return ast::first_expr(e).is_some_and(|x| is_sized_literal(&x));
    }
    let size = ast::first_text(e).filter(|_| e.kind() == SyntaxKind::LiteralExpr);
    size.is_some_and(|t| t.starts_with(|c: char| c.is_ascii_digit())) && ast::text(e).contains('\'')
}

/// Whether `e` names something rather than computes a value.
fn is_name(e: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    matches!(
        e.kind(),
        NameExpr | MemberExpr | SelectExpr | ParenExpr | Error
    )
}

/// The member that `b.q`, `b.q[0]` and `b.q.f` name of `b`.
fn first_member(e: &SyntaxNode) -> Option<String> {
    let mut name = None;
    let mut cur = Some(e.clone());
    while let Some(e) = cur.filter(|e| e.kind() != SyntaxKind::NameExpr) {
        if e.kind() == SyntaxKind::MemberExpr {
            name = ast::name_of(&e);
        }
        cur = ast::first_expr(&e);
    }
    name
}

fn concat_parts(e: &Expr) -> Vec<&Expr> {
    match &e.kind {
        ExprKind::Concat(parts) => parts.iter().flat_map(concat_parts).collect(),
        _ => vec![e],
    }
}

/// Whether a name inside an expression can only be that of a net: it starts
/// no path or select and is no type, function, key or iterator.
fn stands_alone(name: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    let Some(parent) = name.parent() else {
        return true;
    };
    let first = parent.children().next().as_ref() == Some(name);
    let base = matches!(parent.kind(), MemberExpr | SelectExpr | CallExpr | CastExpr);
    !(first && base || ast::is_pattern_key(name))
        && !name.ancestors().any(|n| n.kind() == WithClause)
}

pub(crate) fn res_of(sym: Sym) -> Res {
    match sym {
        Sym::Const { value, ty } => Res::Const(Some((value, ty))),
        Sym::Type(_) => Res::Type,
        Sym::Func { .. } | Sym::Task { .. } => Res::Func,
        Sym::Signal { ty, id } => Res::Signal { ty, dir: None, id },
        Sym::Instance(id) => Res::Instance(id, None),
        Sym::InstArray(elements) => Res::InstArray {
            elements,
            modport: None,
            via: None,
        },
        Sym::IfaceArray { elements, modport } => Res::InstArray {
            elements,
            modport,
            via: None,
        },
        Sym::IfacePort {
            iface: Some(id),
            modport,
        } => Res::Instance(id, modport),
        Sym::GenBlock(frame) => Res::Block(frame, None),
        Sym::GenArray(v) => Res::Blocks(v, None),
        Sym::IfacePort { iface: None, .. } | Sym::Modport(_) => Res::Opaque,
    }
}

/// Minimum bits that hold the value: unsigned bits for a non-negative
/// value, two's complement bits for a negative one. Leading x or z bits
/// that repeat the top bit count once, since they extend as themselves.
pub(crate) fn min_bits(v: &LogicVec) -> u32 {
    match v.to_bigint() {
        Some(b) if b.sign() == num_bigint::Sign::Minus => {
            let m = -(b + num_bigint::BigInt::from(1));
            u32::try_from(m.bits())
                .unwrap_or(u32::MAX)
                .saturating_add(1)
        }
        Some(b) => u32::try_from(b.bits()).unwrap_or(u32::MAX).max(1),
        None => {
            let w = v.width();
            let top = v.get(w - 1);
            if top.is_known() {
                let lead = (0..w).rev().take_while(|&i| v.get(i) == Bit::Zero).count() as u32;
                return (w - lead).max(1);
            }
            let same = (0..w).rev().take_while(|&i| v.get(i) == top).count() as u32;
            w - same + 1
        }
    }
}

impl Elab<'_> {
    /// Whether a skipped DPI import declares a function `name`.
    fn is_dpi(&self, name: &str) -> bool {
        let skipped = |n: &SyntaxNode| {
            let words = ast::tokens(n);
            n.kind() == SyntaxKind::VerifSkip
                && ast::has_token(n, SyntaxKind::KwImport)
                && words.into_iter().any(|t| t.text() == name)
        };
        let mut units = self.lib.units.iter();
        units.any(|u| u.root.descendants().any(|n| skipped(&n)))
    }

    /// The top instance that `$root.top` names (LRM 23.3.1).
    fn root_member(&mut self, e: &SyntaxNode) -> Option<Res> {
        let base = ast::first_expr(e)?;
        if base.kind() != SyntaxKind::SystemCallExpr || ast::text(&base) != "$root" {
            return None;
        }
        let name = ast::name_of(e)?;
        let mut all = self.instances.iter();
        let top = all.find(|(_, i)| i.parent.is_none() && i.name == name);
        if let Some(id) = top.map(|(id, _)| id) {
            return Some(Res::Instance(id, None));
        }
        self.later = true;
        Some(Res::Missing(format!(
            "undeclared identifier '$root.{name}'"
        )))
    }

    pub(crate) fn resolve(&mut self, env: &Env, e: &SyntaxNode) -> Option<Res> {
        if e.kind() == SyntaxKind::MemberExpr {
            if let Some(found) = self.root_member(e) {
                return Some(found);
            }
            if let Some((id, ty)) = self.shared_variable(env, e) {
                let (dir, id) = (None, Some(id));
                return Some(Res::Signal {
                    ty: ty.into(),
                    dir,
                    id,
                });
            }
        }
        match e.kind() {
            SyntaxKind::NameExpr => {
                let mut segs = ast::segments(e);
                match (segs.next(), segs.next(), segs.next()) {
                    (Some(n), None, _) => match self.lookup(env, n) {
                        Some(s) => Some(res_of(s)),
                        None if self.ambiguous(env, n).is_some() => None,
                        None if self.leads_into_block(env, e) => Some(Res::Opaque),
                        None => {
                            // LRM 23.8: the first name of a hierarchical name.
                            let first = e
                                .parent()
                                .filter(|p| p.children().next().as_ref() == Some(e));
                            match first.map(|p| p.kind()) {
                                Some(SyntaxKind::CallExpr | SyntaxKind::ExprStmt) => {
                                    self.subroutine_above(n).map(res_of)
                                }
                                Some(SyntaxKind::MemberExpr | SyntaxKind::SelectExpr) => {
                                    self.upward(env, n, true)
                                }
                                _ => self.upward(env, n, false),
                            }
                        }
                    },
                    (Some(pkg), Some(n), None) => {
                        if self.package_frame(pkg).is_none() {
                            return Some(match self.is_scope(env, pkg) {
                                true => Res::Opaque,
                                false => Res::Missing(format!("undeclared package '{pkg}'")),
                            });
                        }
                        Some(match self.package_sym(pkg, n) {
                            Some(s) => res_of(s),
                            None => Res::Missing(format!("undeclared identifier '{pkg}::{n}'")),
                        })
                    }
                    _ => Some(Res::Opaque),
                }
            }
            SyntaxKind::MemberExpr => {
                let base = ast::first_expr(e)?;
                let name = ast::name_of(e)?;
                let b = self.resolve(env, &base)?;
                Some(self.member(env, b, &name))
            }
            SyntaxKind::SelectExpr => {
                let base = self.resolve(env, &ast::first_expr(e)?)?;
                let part = ast::has_token(e, SyntaxKind::Colon)
                    || ast::has_token(e, SyntaxKind::PlusColon)
                    || ast::has_token(e, SyntaxKind::MinusColon);
                let index = |me: &mut Self| me.eval_self(env, &ast::nth_expr(e, 1)?).as_i64();
                Some(match base {
                    Res::InstArray {
                        elements,
                        modport,
                        via,
                    } => {
                        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                        let Some((low, high)) = self.element_range(env, e, &sub) else {
                            return Some(Res::Opaque);
                        };
                        let all = elements.len();
                        let inside =
                            |k: &[i64]| k.first().is_some_and(|i| (low..=high).contains(i));
                        let chosen = elements.iter().filter(|(k, _)| inside(k));
                        let elements: Vec<(Vec<i64>, InstanceId)> = chosen
                            .map(|(k, id)| (k[usize::from(!part)..].to_vec(), *id))
                            .collect();
                        if elements.is_empty() && all > 0 {
                            let text = ast::text(e);
                            return Some(Res::Missing(format!("'{text}' does not exist")));
                        }
                        match elements.as_slice() {
                            [(k, id)] if k.is_empty() => {
                                self.seen_through(via, Res::Instance(*id, modport))
                            }
                            _ => Res::InstArray {
                                elements: Rc::new(elements),
                                modport,
                                via,
                            },
                        }
                    }
                    Res::Blocks(v, via) if !part => {
                        match index(self).and_then(|i| v.iter().find(|(k, _, _)| *k == i)) {
                            Some((_, f, _)) => Res::Block(*f, via),
                            None => match index(self) {
                                Some(i) if !v.is_empty() => {
                                    let text = ast::first_expr(e).map(|b| ast::text(&b));
                                    let text = text.unwrap_or_default();
                                    Res::Missing(format!("'{text}[{i}]' does not exist"))
                                }
                                _ => Res::Opaque,
                            },
                        }
                    }
                    Res::Signal { ty, dir, id } => {
                        let ty = if part {
                            Ty::logic(self.shape(env, e).width, false)
                        } else {
                            select_elem(&ty)
                        };
                        Res::Signal {
                            ty: ty.into(),
                            dir,
                            id,
                        }
                    }
                    Res::Const(Some((array, ty))) if !part => {
                        let at = ty.unpacked.first().zip(index(self));
                        let inside = at.filter(|(d, i)| (d.0.min(d.1)..=d.0.max(d.1)).contains(i));
                        let item = inside.and_then(|(d, i)| match &*array {
                            Value::Array(items) => items.get(d.0.abs_diff(i) as usize),
                            _ => None,
                        });
                        Res::Const(item.map(|v| (Rc::new(v.clone()), Rc::new(select_elem(&ty)))))
                    }
                    Res::Const(_) => Res::Const(None),
                    other => other,
                })
            }
            SyntaxKind::ParenExpr => {
                let inner = ast::first_expr(e)?;
                self.resolve(env, &inner)
            }
            _ => Some(Res::Opaque),
        }
    }

    /// The lowest and highest index that select `e` of an array takes.
    pub(crate) fn element_range(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        sub: &[SyntaxNode],
    ) -> Option<(i64, i64)> {
        let mut bound = |k: usize| self.eval_self(env, sub.get(k)?).as_i64();
        let first = bound(1)?;
        let other = if ast::has_token(e, SyntaxKind::Colon) {
            bound(2)?
        } else if ast::has_token(e, SyntaxKind::PlusColon) {
            first.checked_add(bound(2)?)?.checked_sub(1)?
        } else if ast::has_token(e, SyntaxKind::MinusColon) {
            first.checked_sub(bound(2)?)?.checked_add(1)?
        } else {
            first
        };
        Some((first.min(other), first.max(other)))
    }

    /// An instance above the current one named `n`, by instance or
    /// definition name, or an instance or generate block declared around one
    /// of these (LRM 23.8).
    fn upward(&mut self, env: &Env, n: &str, dotted: bool) -> Option<Res> {
        if dotted && self.awaits(env, n) {
            return self.not_yet(n);
        }
        if !self.expands() && !self.finalizing {
            return match self.upward_module(n, dotted) {
                Some(Near::Scope(s)) => Some(res_of(s)),
                Some(Near::Awaited) => self.not_yet(n),
                None if dotted => self.not_yet(n),
                None => None,
            };
        }
        for k in (0..self.stack.len()).rev() {
            let id = self.stack[k].id;
            if dotted {
                let below = self.stack.get(k + 1).map(|st| st.id);
                let awaited = self.stack[k].awaited.clone();
                match self.scope_around(id, below, awaited.as_deref(), n) {
                    Some(Near::Scope(s)) => {
                        self.unique_below(k);
                        return Some(res_of(s));
                    }
                    Some(Near::Awaited) => return self.not_yet(n),
                    None => {}
                }
            }
            let inst = &self.instances[id];
            if inst.definition == n {
                self.unique_below(k + 1);
                return Some(Res::Instance(id, None));
            }
            if inst.name == n {
                self.unique_below(k);
                return Some(Res::Instance(id, None));
            }
        }
        self.not_above(n);
        match dotted {
            true => self.not_yet(n),
            false => None,
        }
    }

    /// Notes that `n` can be an instance that is not elaborated yet, such as
    /// one declared further on.
    fn not_yet(&mut self, n: &str) -> Option<Res> {
        if !self.expands() {
            self.depends_above(0, n);
        }
        self.later = true;
        None
    }

    /// The direction port `name` has in `modport` of interface `id`.
    fn modport_dir(&self, id: InstanceId, modport: &str, name: &str) -> Option<Direction> {
        let mut modports = self.instances[id].modports.iter();
        let modport = modports.find(|m| m.name == modport)?;
        let member = modport.members.iter().find(|(n, _)| n == name)?;
        Some(member.1)
    }

    /// The constant or type `name` of instance `id`, seen through a modport
    /// if one is given.
    pub(crate) fn member_const(
        &mut self,
        id: InstanceId,
        modport: Option<&str>,
        name: &str,
    ) -> Option<Sym> {
        // LRM 25.10: a modport limits only what it can list.
        if modport.is_some_and(|m| self.modport_dir(id, m, name).is_some()) {
            return None;
        }
        // LRM 26.3: what an instance imports is not seen from outside.
        let frame = self.inst_frame(id).filter(|f| self.declares(*f, name))?;
        let sym = self.frames[frame].names.get(name)?;
        matches!(sym, Sym::Const { .. } | Sym::Type(_)).then(|| sym.clone())
    }

    fn member(&mut self, env: &Env, base: Res, name: &str) -> Res {
        match base {
            Res::Instance(id, mp) => {
                if let Some(s) = self.member_const(id, mp.as_deref(), name) {
                    return res_of(s);
                }
                let def = self.instances[id].definition.clone();
                let mut dir = None;
                if let Some(mp) = mp {
                    let Some(d) = self.modport_dir(id, &mp, name) else {
                        let message = format!("'{name}' is not in modport '{mp}' of '{def}'");
                        return Res::Missing(message);
                    };
                    match self.modport_expr(env, id, &mp, name) {
                        None => dir = Some((d, mp)),
                        Some((None, _)) => {
                            let message = format!("'{name}' of modport '{mp}' stands for nothing");
                            return Res::Missing(message);
                        }
                        Some((Some(x), at)) => {
                            let dir = Some((d, mp));
                            return match self.resolve(&at, &x) {
                                Some(Res::Signal { ty, id, .. }) => Res::Signal { ty, dir, id },
                                Some(constant @ Res::Const(_)) => constant,
                                _ if !is_name(&x) => {
                                    let shape = self.shape(&at, &x);
                                    let ty = Ty::logic(shape.width, shape.signed);
                                    Res::Signal {
                                        ty: ty.into(),
                                        dir,
                                        id: None,
                                    }
                                }
                                _ => Res::Opaque,
                            };
                        }
                    }
                }
                let frame = self.inst_frame(id).filter(|f| self.declares(*f, name));
                let sym = frame.and_then(|f| self.frames[f].names.get(name).cloned());
                let via = self.instances[id].module.map(|_| id);
                match sym {
                    Some(Sym::Signal { ty, id }) => {
                        self.seen_through(via, Res::Signal { ty, dir, id })
                    }
                    Some(Sym::Modport(_)) => Res::Instance(id, Some(name.to_string())),
                    Some(s) => self.seen_through(via, res_of(s)),
                    None if self.is_unknown_module(id) => Res::Opaque,
                    None => {
                        if let Some(found) = self.in_block(id, "", name) {
                            return found;
                        }
                        if self.stack.iter().any(|st| st.id == id) || self.is_open(id) {
                            self.later = true;
                        } else if self.has_named_block(id, name) {
                            return Res::Opaque;
                        }
                        // The message names the full path.
                        self.unique_below(0);
                        Res::Missing(format!(
                            "'{name}' is not declared in '{}'",
                            self.instances[id].path
                        ))
                    }
                }
            }
            Res::Blocked(id, path) => match self.in_block(id, &path, name) {
                Some(found) => found,
                None => Res::Missing(format!("'{name}' is not declared in the block '{path}'")),
            },
            Res::Block(f, via) => match self.frames[f].names.get(name).cloned() {
                Some(s) => self.seen_through(via, res_of(s)),
                None => {
                    match self.in_generate_block(f, via, name) {
                        Some(Res::Opaque) if !self.finalizing => {}
                        Some(found) => return found,
                        None => {}
                    }
                    // An instance in it may not be elaborated yet.
                    self.later = true;
                    Res::Missing(format!("'{name}' is not declared in the generate block"))
                }
            },
            Res::Signal { ty, dir, id } => match ty.members.iter().find(|m| m.name == name) {
                Some(m) => Res::Signal {
                    ty: m.ty.clone().into(),
                    dir,
                    id,
                },
                None if is_structure(&ty) => {
                    Res::Missing(format!("the structure has no member '{name}'"))
                }
                None => Res::Opaque,
            },
            Res::InstArray {
                elements,
                modport: None,
                via,
            } if elements.iter().all(|(_, id)| self.has_modport(*id, name)) => Res::InstArray {
                elements,
                modport: Some(name.to_string()),
                via,
            },
            Res::Const(Some((value, ty))) => {
                let part = ty.members.iter().find(|m| m.name == name).and_then(|m| {
                    let lsb = Some(i64::from(m.offset));
                    let bits = flatten(&value)?.part_select(lsb, total_width(&m.ty));
                    Some((Rc::new(Value::Logic(bits)), Rc::new(m.ty.clone())))
                });
                Res::Const(part)
            }
            Res::Missing(m) => Res::Missing(m),
            _ => Res::Opaque,
        }
    }

    fn has_modport(&self, id: InstanceId, name: &str) -> bool {
        self.instances[id].modports.iter().any(|m| m.name == name)
    }

    pub(crate) fn check_item(&mut self, env: &Env, node: &SyntaxNode) {
        self.cur_unit = self.lib.unit_of(node);
        self.repetitions(env, node);
        match node.kind() {
            SyntaxKind::ModportDecl => self.check_modport(env, node),
            SyntaxKind::ContinuousAssign => {
                for ai in ast::children(node, SyntaxKind::AssignItem) {
                    let ex: Vec<SyntaxNode> = ast::exprs(&ai).collect();
                    if let (Some(l), Some(r)) = (ex.first(), ex.get(1)) {
                        let span = self.lib.span(&ai);
                        self.check_assign(env, l, r, true, span);
                    }
                }
            }
            SyntaxKind::Declarator | SyntaxKind::AnsiPort => {
                let value = ast::last_expr(node);
                let declared = ast::name_of(node).and_then(|n| self.lookup(env, &n));
                if let (Some(r), Some(Sym::Signal { ty, .. })) = (&value, &declared) {
                    let span = self.lib.span(node);
                    self.shape_check(env, ty, r, span);
                }
                let checked = value.filter(|r| self.rvalue(env, r));
                if let (Some(r), Some(Sym::Signal { ty, .. })) = (checked, declared) {
                    let span = self.lib.span(node);
                    self.enum_assign(env, &ty, &r, false, span);
                    self.width_check(env, &ty, &r, span);
                }
            }
            SyntaxKind::AlwaysConstruct
            | SyntaxKind::InitialConstruct
            | SyntaxKind::FinalConstruct => {
                let mut e = env.clone();
                for c in node.children() {
                    self.stmt(&mut e, &c);
                }
            }
            SyntaxKind::NetAlias => {
                for x in ast::exprs(node) {
                    self.connection_expr(env, &x);
                }
            }
            SyntaxKind::GateInstantiation => {
                for gate in ast::children(node, SyntaxKind::GateInstance) {
                    for x in ast::exprs(&gate) {
                        self.connection_expr(env, &x);
                    }
                }
            }
            SyntaxKind::HierInstance => {
                let count = ast::green_nodes(node, SyntaxKind::ArgList).count();
                let nodes = node.descendants();
                let lists = nodes.filter(|n| n.kind() == SyntaxKind::ArgList);
                for list in lists.take(count) {
                    for a in list.children() {
                        for x in ast::exprs(&a) {
                            self.connection_expr(env, &x);
                        }
                    }
                }
            }
            _ => {}
        }
        let procs = self.lower_item(env, node);
        if let Some(id) = self.current() {
            self.instances[id].processes.extend(procs);
        }
    }

    fn check_assign(
        &mut self,
        env: &Env,
        l: &SyntaxNode,
        r: &SyntaxNode,
        continuous: bool,
        span: Option<verilox_span::Span>,
    ) {
        let lok = self.lvalue(env, l, continuous);
        let rok = self.rvalue(env, r);
        if lok {
            if let Some(t) = self.expr_ty(env, l) {
                self.shape_check(env, &t, r, span);
            }
        }
        if !(lok && rok) {
            return;
        }
        let lty = match self.expr_ty(env, l) {
            Some(t) => t,
            None => {
                let s = self.shape(env, l);
                Ty::logic(s.width, s.signed)
            }
        };
        self.enum_assign(env, &lty, r, false, span);
        self.width_check(env, &lty, r, span);
    }

    fn width_check(
        &mut self,
        env: &Env,
        lty: &Ty,
        r: &SyntaxNode,
        span: Option<verilox_span::Span>,
    ) {
        if !lty.is_integral() || !lty.unpacked.is_empty() {
            return;
        }
        if self
            .expr_ty(env, r)
            .is_some_and(|t| !t.is_integral() || !t.unpacked.is_empty())
        {
            return;
        }
        let lw = lty.width();
        if let Some(v) = self.try_const(env, r) {
            let bits = match &v {
                Value::Logic(l) => min_bits(l),
                Value::Str(s) => (s.len() as u32).saturating_mul(8),
                Value::Real(_) | Value::Array(_) => return,
            };
            if bits > lw && !self.is_dead(env, r) {
                self.diag(
                    Code::WidthTrunc,
                    span,
                    format!(
                        "assignment truncates {bits}-bit constant {} to {lw} bits",
                        v.display()
                    ),
                );
            }
            return;
        }
        let Some(ew) = self.eff_width(env, r) else {
            return;
        };
        if ew > lw && !self.is_dead(env, r) {
            self.diag(
                Code::WidthTrunc,
                span,
                format!("assignment truncates {ew}-bit value to {lw} bits"),
            );
        }
    }

    pub(crate) fn try_const(&mut self, env: &Env, e: &SyntaxNode) -> Option<Value> {
        if self.is_const(env, e) {
            Some(self.eval_self(env, e))
        } else {
            None
        }
    }

    pub(crate) fn is_const(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        match crate::scope::item_use(env, e) {
            Some(ItemUse::Elem(a)) => return a.value.is_some(),
            Some(ItemUse::Index(_)) => return true,
            None => {}
        }
        if let Some((x, at, _)) = self.let_expansion(env, e) {
            return self.is_const(&at, &x);
        }
        if matches!(e.kind(), SyntaxKind::CallExpr | SyntaxKind::MemberExpr) {
            if let Some(m) = self.method_call(env, e) {
                return self.method_is_const(env, &m);
            }
        }
        match e.kind() {
            SyntaxKind::LiteralExpr => true,
            SyntaxKind::CastExpr => {
                let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                let operand = sub.last().filter(|x| self.is_typed_const(env, x));
                operand.is_some() && sub.iter().rev().skip(1).all(|x| self.is_const(env, x))
            }
            SyntaxKind::TypeRefExpr => true,
            SyntaxKind::NameExpr => matches!(
                self.lookup_expr(env, e),
                Some(Sym::Const { .. } | Sym::Type(_))
            ),
            SyntaxKind::MemberExpr => {
                let base = ast::first_expr(e);
                base.is_some_and(|b| self.is_const(env, &b)) || self.lookup_expr(env, e).is_some()
            }
            SyntaxKind::SystemCallExpr => {
                let name = ast::first_text(e).unwrap_or_default();
                if matches!(
                    name,
                    "$bits"
                        | "$size"
                        | "$high"
                        | "$low"
                        | "$left"
                        | "$right"
                        | "$increment"
                        | "$dimensions"
                        | "$unpacked_dimensions"
                ) {
                    return true;
                }
                let pure = matches!(
                    name,
                    "$clog2"
                        | "$signed"
                        | "$unsigned"
                        | "$countones"
                        | "$countbits"
                        | "$onehot"
                        | "$onehot0"
                        | "$isunknown"
                        | "$rtoi"
                        | "$realtobits"
                        | "$shortrealtobits"
                );
                if !pure && real_function(name).is_none() {
                    return false;
                }
                let args = self.sys_args(e);
                args.iter().all(|a| self.is_const(env, a))
            }
            SyntaxKind::CallExpr => {
                let callee = self
                    .callee(env, e)
                    .filter(|_| self.call_target(env, e).is_some());
                if !callee.is_some_and(|c| self.is_closed(&c)) {
                    return false;
                }
                let args: Vec<SyntaxNode> = ast::child(e, SyntaxKind::ArgList)
                    .map(|l| l.children().flat_map(|a| ast::exprs(&a)).collect())
                    .unwrap_or_default();
                args.iter().all(|a| self.is_const(env, a))
            }
            SyntaxKind::AssignPatternExpr
            | SyntaxKind::StreamingExpr
            | SyntaxKind::Error
            | SyntaxKind::MinTypMaxExpr
            | SyntaxKind::AssignExpr => false,
            _ => ast::exprs(e).all(|c| self.is_const(env, &c)),
        }
    }

    /// Whether `e` is constant once an assignment gives its patterns a type.
    pub(crate) fn is_typed_const(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        use SyntaxKind::*;
        match e.kind() {
            // A key names a member or an element.
            PatternItem => match ast::last_expr(e).as_ref() {
                Some(v) => self.is_typed_const(env, v),
                None => false,
            },
            AssignPatternExpr | ConcatExpr | ParenExpr | ConditionalExpr | TaggedExpr => e
                .children()
                .filter(|c| c.kind() == PatternItem || ast::is_expr(c.kind()))
                .all(|c| self.is_typed_const(env, &c)),
            _ => self.is_const(env, e),
        }
    }

    /// Width an expression needs (constants count only their significant
    /// bits), or `None` when it is not known.
    pub(crate) fn eff_width(&mut self, env: &Env, e: &SyntaxNode) -> Option<u32> {
        let need = self.need(env, e);
        self.bits(env, e, need)
    }

    fn bits(&mut self, env: &Env, e: &SyntaxNode, need: Need) -> Option<u32> {
        match need {
            Need::Bits(n) => n,
            Need::Const => match self.eval_self(env, e) {
                Value::Logic(v) => Some(min_bits(&v)),
                Value::Str(s) => Some((s.len() as u32).saturating_mul(8).max(1)),
                Value::Real(_) | Value::Array(_) => None,
            },
        }
    }

    /// Asks each operand whether it is constant only once, so a long chain
    /// of operators takes linear time.
    fn need(&mut self, env: &Env, e: &SyntaxNode) -> Need {
        use SyntaxKind::*;
        let small = u32::from(e.text_range().len()) <= 1024;
        let sub = match e.kind() {
            ParenExpr | UnaryExpr | BinaryExpr | ConditionalExpr => ast::exprs(e).collect(),
            _ => Vec::new(),
        };
        let (operands, rest): (&[SyntaxNode], &[SyntaxNode]) =
            match (e.kind(), ast::operator(e), sub.as_slice()) {
                (ParenExpr, _, [_]) | (UnaryExpr, Some(Plus | Minus | Tilde), [_]) => (&sub, &[]),
                (BinaryExpr, Some(op), [_, _]) if !is_relation(op) => match op {
                    Shl | Shr | AShl | AShr | StarStar => sub.split_at(1),
                    _ => (&sub, &[]),
                },
                (ConditionalExpr, _, [_, _, _]) => {
                    let (cond, values) = sub.split_at(1);
                    let chosen = self.try_const(env, &cond[0]).as_ref().and_then(truth);
                    match chosen {
                        Some(true) => (&values[..1], cond),
                        Some(false) => (&values[1..], cond),
                        None => (values, cond),
                    }
                }
                (kind, _, _) => {
                    if small && self.is_const(env, e) {
                        return Need::Const;
                    }
                    if sub.first().is_some_and(|b| b.kind() == MemberExpr) || kind == MemberExpr {
                        if let Some(Res::Const(Some((v, _)))) = self.resolve(env, e) {
                            if let Value::Logic(v) = &*v {
                                return Need::Bits(Some(min_bits(v)));
                            }
                        }
                    }
                    return Need::Bits(match kind {
                        NameExpr | MemberExpr | SelectExpr | ConcatExpr | ReplicationExpr
                        | CastExpr | CallExpr | SystemCallExpr | LiteralExpr | InsideExpr => {
                            Some(self.shape(env, e).width)
                        }
                        UnaryExpr => Some(1),
                        BinaryExpr if ast::operator(e).is_some_and(is_relation) => Some(1),
                        _ => None,
                    });
                }
            };
        let needs: Vec<Need> = operands.iter().map(|x| self.need(env, x)).collect();
        if small
            && needs.iter().all(|n| matches!(n, Need::Const))
            && rest.iter().all(|x| self.is_const(env, x))
        {
            return Need::Const;
        }
        // Who writes a size on a constant to add or multiply wants that many
        // bits of the result.
        let grows = matches!(ast::operator(e), Some(Plus | Minus | Star));
        let mut most = Some(0);
        for (x, need) in operands.iter().zip(needs) {
            let bits = match grows && e.kind() == BinaryExpr && is_sized_literal(x) {
                true => Some(self.shape(env, x).width),
                false => self.bits(env, x, need),
            };
            most = most.zip(bits).map(|(a, b): (u32, u32)| a.max(b));
        }
        Need::Bits(most)
    }

    fn root_name(e: &SyntaxNode) -> Option<SyntaxNode> {
        let mut cur = e.clone();
        loop {
            if cur.kind() == SyntaxKind::NameExpr {
                return Some(cur);
            }
            cur = ast::first_expr(&cur)?;
        }
    }

    /// LRM 6.20, 27.4: reports the constants that an assignment to `e` would
    /// change.
    pub(crate) fn constant_target(&mut self, env: &Env, e: &SyntaxNode) {
        use SyntaxKind::*;
        match e.kind() {
            ConcatExpr | ParenExpr | StreamingExpr | AssignPatternExpr => {
                for x in ast::exprs(e) {
                    self.constant_target(env, &x);
                }
            }
            NameExpr | MemberExpr | SelectExpr => {
                // The counters of unrolled loops are constants among the locals.
                let name = Self::root_name(e).and_then(|r| ast::path_segments(&r).pop());
                let local = |f: &Frame| name.as_ref().is_some_and(|n| f.names.contains_key(n));
                if env.locals.iter().any(local) {
                    return;
                }
                if e.kind() != SelectExpr && matches!(self.resolve(env, e), Some(Res::Const(_))) {
                    let message = format!("assignment to constant '{}'", ast::text(e));
                    let span = self.lib.span(e);
                    self.diag(Code::ConstAssign, span, message);
                } else if let Some(base) = ast::first_expr(e).as_ref() {
                    self.constant_target(env, base);
                }
            }
            BinaryExpr | UnaryExpr | ConditionalExpr | LiteralExpr | ReplicationExpr | CallExpr
            | SystemCallExpr | IncDecExpr | AssignExpr => {
                let message = format!("'{}' cannot be assigned", ast::text(e));
                self.diag(Code::NotTarget, self.lib.span(e), message);
            }
            _ => {}
        }
    }

    pub(crate) fn undeclared(&mut self, env: &Env, e: &SyntaxNode) {
        let Some(root) = Self::root_name(e) else {
            return;
        };
        let segs = ast::path_segments(&root);
        let [name] = segs.as_slice() else { return };
        if self.is_opaque(name) {
            return;
        }
        let span = self.lib.span(&root);
        // LRM 23.6: a path can start at any top module.
        if self.top_names.contains(name) {
            let is_argument = |n: SyntaxNode| n.kind() == SyntaxKind::SystemCallExpr;
            if root != *e {
                let path = ast::text(e);
                let message = format!("'{path}' is not followed, it is in another top module");
                self.diag(Code::Unfollowed, self.lib.span(e), message);
                return;
            }
            if e.ancestors().any(is_argument) {
                return;
            }
        }
        self.unresolved(env, name, "identifier", span);
    }

    /// LRM 10.3 (Table 10-1): nets are not assigned in procedural code.
    fn proc_net(&mut self, env: &Env, l: &SyntaxNode) {
        use SyntaxKind::*;
        match l.kind() {
            ConcatExpr | ParenExpr => {
                for x in ast::exprs(l) {
                    self.proc_net(env, &x);
                }
            }
            NameExpr | MemberExpr | SelectExpr => {
                let Some(root) = Self::root_name(l) else {
                    return;
                };
                if let Some(Res::Signal { id: Some(sig), .. }) = self.resolve(env, &root) {
                    let signal = self.instances[sig.instance()].signals.get(sig.index());
                    if let Some(s) = signal.filter(|s| s.kind == SignalKind::Net) {
                        let message = format!("net '{}' is assigned in procedural code", s.name);
                        let span = self.lib.span(l);
                        self.diag(Code::ProcNet, span, message);
                    }
                }
            }
            _ => {}
        }
    }

    /// LRM 6.19.3: an enum variable is assigned only values of its type:
    /// its constants, variables of the type and casts to it.
    fn enum_assign(
        &mut self,
        env: &Env,
        lty: &Ty,
        r: &SyntaxNode,
        compound: bool,
        span: Option<verilox_span::Span>,
    ) {
        // A select through packed dimensions drops the enum values, and with
        // them the type.
        if !lty.is_enum() {
            return;
        }
        if compound || self.enum_value(env, r, lty) == Some(false) {
            let name = lty.name.clone().unwrap_or_else(|| "enum".to_string());
            let message =
                format!("value assigned to a variable of type '{name}' is not of that type");
            self.diag(Code::EnumAssign, span, message);
        }
    }

    /// LRM 6.19.3 with 13.5: an input argument is assigned to its formal.
    fn enum_args(&mut self, env: &Env, call: &SyntaxNode) {
        let Some(list) = ast::child(call, SyntaxKind::ArgList) else {
            return;
        };
        let args: Vec<SyntaxNode> = list.children().collect();
        if args.iter().any(|a| a.kind() == SyntaxKind::NamedArg) {
            return;
        }
        let Some(callee) = self.callee(env, call) else {
            return;
        };
        let def_env = Env {
            frames: callee.frames.clone(),
            ..Env::default()
        };
        let formals = self.formals(&def_env, &callee.node);
        for (f, a) in formals.iter().zip(&args) {
            let Some(x) = ast::first_expr(a) else {
                continue;
            };
            if f.dir == Direction::In {
                let span = self.lib.span(&x);
                self.enum_assign(env, &f.ty, &x, false, span);
            }
        }
    }

    /// LRM 6.19.3 with 23.3.3: a port connection is a continuous assignment
    /// to the port, or from it.
    fn enum_port(&mut self, env: &Env, x: &SyntaxNode, p: &Port, span: Option<verilox_span::Span>) {
        let Some(pty) = &p.ty else { return };
        match p.direction {
            Direction::In => self.enum_assign(env, pty, x, false, span),
            Direction::Out => {
                let Some(lty) = self.expr_ty(env, x) else {
                    return;
                };
                let same = pty.is_enum() && pty.origin == lty.origin && same_values(pty, &lty);
                if lty.is_enum() && !same {
                    let name = lty.name.clone().unwrap_or_else(|| "enum".to_string());
                    let message = format!(
                        "value assigned to a variable of type '{name}' is not of that type"
                    );
                    self.diag(Code::EnumAssign, span, message);
                }
            }
            _ => {}
        }
    }

    /// LRM 6.19.4: `++` and `--` on an enum variable give an integer.
    fn enum_step(&mut self, env: &Env, t: &SyntaxNode, x: &SyntaxNode) {
        if let Some(lty) = self.expr_ty(env, t) {
            let span = self.lib.span(x);
            self.enum_assign(env, &lty, x, true, span);
        }
    }

    /// Whether `r` is of the enum type `ty`; `None` when that is not known.
    fn enum_value(&mut self, env: &Env, r: &SyntaxNode, ty: &Ty) -> Option<bool> {
        use SyntaxKind::*;
        let same = |t: &Ty| t.is_enum() && t.origin == ty.origin && same_values(t, ty);
        match r.kind() {
            ParenExpr => self.enum_value(env, ast::first_expr(r).as_ref()?, ty),
            ConditionalExpr => {
                let sub: Vec<SyntaxNode> = ast::exprs(r).collect();
                let a = self.enum_value(env, sub.get(1)?, ty);
                let b = self.enum_value(env, sub.get(2)?, ty);
                match (a, b) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (Some(true), Some(true)) => Some(true),
                    _ => None,
                }
            }
            CastExpr => {
                let to = r.children().next()?;
                match to.kind() {
                    DataType => Some(same(&self.resolve_type(env, &to))),
                    NameExpr => match self.lookup_expr(env, &to) {
                        Some(Sym::Type(t)) => Some(same(&t)),
                        _ => None,
                    },
                    _ => Some(false),
                }
            }
            NameExpr | MemberExpr | SelectExpr | CallExpr => self
                .expr_ty(env, r)
                .filter(|t| t.base != Base::Enum || !t.enum_values.is_empty())
                .map(|t| same(&t)),
            LiteralExpr | BinaryExpr | UnaryExpr | ConcatExpr | ReplicationExpr | InsideExpr => {
                Some(false)
            }
            _ => None,
        }
    }

    /// Reports the plain names in a constant expression that nothing
    /// declares and, in the value of a parameter, the specparams (LRM 6.20.5).
    pub(crate) fn const_names(&mut self, env: &Env, x: &SyntaxNode, param: bool) {
        // A with clause and a pattern declare names of their own.
        let binds = |k| matches!(k, SyntaxKind::WithClause | SyntaxKind::KwMatches);
        if ast::contains(x, binds) {
            return;
        }
        let names: Vec<SyntaxNode> = x
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::NameExpr)
            .collect();
        for n in names {
            let first_of = |k: SyntaxKind| {
                n.parent()
                    .is_some_and(|p| p.kind() == k && p.children().next().as_ref() == Some(&n))
            };
            if ast::is_pattern_key(&n)
                || first_of(SyntaxKind::CallExpr)
                || first_of(SyntaxKind::MemberExpr)
                || crate::scope::item_use(env, &n).is_some()
            {
                continue;
            }
            let segs = ast::path_segments(&n);
            let Some(span) = self.lib.span(&n) else {
                continue;
            };
            let name = match segs.as_slice() {
                [name] => name,
                [_, _] => {
                    if let Some(Res::Missing(message)) = self.resolve(env, &n) {
                        if self.const_seen.insert(span) {
                            self.diag(Code::Undeclared, Some(span), message);
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            match self.lookup(env, name) {
                Some(_) => {
                    let owner = env
                        .frames
                        .iter()
                        .rev()
                        .find(|f| self.frames[**f].names.contains_key(name));
                    let spec = param
                        && env.locals.iter().all(|f| !f.names.contains_key(name))
                        && owner.is_some_and(|f| self.specparams.contains(&(*f, name.clone())));
                    if spec && self.const_seen.insert(span) {
                        let message = format!("specparam '{name}' is used in a parameter");
                        self.diag(Code::Specparam, Some(span), message);
                    }
                }
                None => {
                    if !self.is_opaque(name) && self.const_seen.insert(span) {
                        self.unresolved(env, name, "identifier", Some(span));
                    }
                }
            }
        }
    }

    /// Whether `name` is a class, a covergroup, a program or a forward typedef
    /// somewhere in the sources.
    pub(crate) fn is_opaque(&mut self, name: &str) -> bool {
        let (classes, forwards) = self.opaque_names();
        classes.contains(name) || forwards.contains(name)
    }

    fn opaque_names(
        &mut self,
    ) -> &(
        std::collections::HashSet<String>,
        std::collections::HashSet<String>,
    ) {
        let lib = self.lib;
        self.opaque.get_or_insert_with(|| {
            let mut classes = std::collections::HashSet::new();
            let mut forwards = std::collections::HashSet::new();
            for unit in &lib.units {
                let mut pending = false;
                for el in unit.root.descendants_with_tokens() {
                    let Some(t) = el.as_token() else {
                        let forward = el.as_node().filter(|n| {
                            n.kind() == SyntaxKind::TypedefDecl
                                && ast::child(n, SyntaxKind::DataType).is_none()
                        });
                        if let Some(name) = forward.and_then(ast::name_of) {
                            forwards.insert(name);
                        }
                        continue;
                    };
                    let k = t.kind();
                    if k.is_trivia() {
                        continue;
                    }
                    if pending {
                        match k {
                            SyntaxKind::Ident | SyntaxKind::EscapedIdent => {
                                classes.insert(t.text().trim_start_matches('\\').to_string());
                                pending = false;
                            }
                            SyntaxKind::KwAutomatic | SyntaxKind::KwStatic => {}
                            _ => pending = false,
                        }
                    }
                    if matches!(
                        k,
                        SyntaxKind::KwClass | SyntaxKind::KwCovergroup | SyntaxKind::KwProgram
                    ) {
                        pending = true;
                    }
                }
            }
            (classes, forwards)
        })
    }

    /// Whether `name::` can stand before a name without being a package.
    fn is_scope(&mut self, env: &Env, name: &str) -> bool {
        name == "std" || self.is_opaque(name) || self.lookup(env, name).is_some()
    }

    /// The type that a typedef after its use completes, when a forward typedef
    /// comes before (LRM 6.18), or a type that the completed one uses.
    pub(crate) fn completed_type(
        &mut self,
        env: &Env,
        tn: &SyntaxNode,
        segs: &[String],
    ) -> Option<Ty> {
        let [name] = segs else {
            return None;
        };
        if self.completing.is_empty() && !self.opaque_names().1.contains(name) {
            return None;
        }
        let completes = |n: &SyntaxNode| {
            n.kind() == SyntaxKind::TypedefDecl
                && ast::child(n, SyntaxKind::DataType).is_some()
                && ast::name_of(n).as_ref() == Some(name)
        };
        let mut scopes = tn.ancestors().skip(1);
        let full = scopes.find_map(|scope| scope.children().find(completes))?;
        if self.completing.contains(&full) {
            return None;
        }
        self.completing.push(full.clone());
        let ty = ast::child(&full, SyntaxKind::DataType).map(|dt| self.resolve_type(env, &dt));
        let ty = ty.map(|ty| self.with_unpacked(env, &full, ty));
        self.completing.pop();
        let mut ty = ty?;
        ty.name = Some(format!("{}{name}", env.type_prefix));
        ty.name_dims = ty.unpacked.len() as u32;
        Some(ty)
    }

    /// LRM 6.18: a type name is declared before it is used.
    pub(crate) fn unknown_type(&mut self, env: &Env, tn: &SyntaxNode, segs: &[String]) {
        let known = match segs {
            // LRM 15.3, 15.4, 9.7: classes of the built-in std package.
            [name] => {
                matches!(name.as_str(), "mailbox" | "semaphore" | "process")
                    || self.lib.find(name).is_some()
                    || self.is_opaque(name)
            }
            [scope, name] => {
                self.is_opaque(name)
                    || self.package_frame(scope).is_none() && self.is_scope(env, scope)
            }
            _ => true,
        };
        if known {
            return;
        }
        if let Some(span) = self.lib.span(tn).filter(|s| self.const_seen.insert(*s)) {
            match segs {
                [name] if self.ambiguous(env, name).is_some() => {
                    self.unresolved(env, name, "type", Some(span));
                }
                _ => {
                    let message = format!("unknown type '{}'", segs.join("::"));
                    self.diag(Code::UnknownType, Some(span), message);
                }
            }
        }
    }

    /// LRM 6.18: a forward typedef is completed in the scope that has it.
    pub(crate) fn forward_typedefs(&mut self, env: &Env, nodes: &[SyntaxNode]) {
        let Some(&frame) = env.frames.last() else {
            return;
        };
        for n in nodes {
            if n.kind() != SyntaxKind::TypedefDecl || ast::child(n, SyntaxKind::DataType).is_some()
            {
                continue;
            }
            let Some(name) = ast::name_of(n) else {
                continue;
            };
            if self.frames[frame].names.contains_key(&name) || self.opaque_names().0.contains(&name)
            {
                continue;
            }
            if let Some(span) = self.lib.span(n).filter(|s| self.const_seen.insert(*s)) {
                let message = format!("forward typedef '{name}' is never completed");
                self.diag(Code::UnknownType, Some(span), message);
            }
        }
    }

    /// LRM 11.5.1: the width of an indexed part-select is a positive constant.
    fn select_width(&mut self, env: &Env, e: &SyntaxNode) {
        if !(ast::has_token(e, SyntaxKind::PlusColon) || ast::has_token(e, SyntaxKind::MinusColon))
        {
            return;
        }
        let Some(w) = ast::nth_expr(e, 2) else {
            return;
        };
        let Some(v) = self.try_const(env, &w) else {
            return;
        };
        if let Some(n) = v.as_i64().filter(|n| *n <= 0) {
            let span = self.lib.span(&w);
            let message = format!("width of an indexed part-select is {n}, it must be positive");
            self.diag(Code::SelectWidth, span, message);
        }
    }

    /// Bits of a streaming concatenation of fixed-size operands.
    pub(crate) fn stream_width(&mut self, env: &Env, e: &SyntaxNode) -> Option<u32> {
        let mut total = 0u32;
        for x in stream_parts(e)?.0 {
            let width = match self.expr_ty(env, &x) {
                Some(t) if !t.is_integral() || t.resizable => return None,
                Some(t) if !t.unpacked.is_empty() => total_width(&t),
                _ => self.shape(env, &x).width,
            };
            total = total.saturating_add(width);
        }
        Some(total).filter(|w| *w <= MAX_WIDTH)
    }

    /// LRM 11.4.14.3: a stream is not wider than the target it is assigned
    /// to. LRM 10.9.1: a positional pattern has one value per element or
    /// member.
    pub(crate) fn shape_check(
        &mut self,
        env: &Env,
        lty: &Ty,
        r: &SyntaxNode,
        span: Option<verilox_span::Span>,
    ) {
        if lty.resizable {
            return;
        }
        match r.kind() {
            SyntaxKind::StreamingExpr => {
                if !lty.is_integral() || !lty.unpacked.is_empty() {
                    return;
                }
                let lw = lty.width();
                if let Some(w) = self.stream_width(env, r).filter(|w| *w > lw) {
                    let message = format!(
                        "stream of {w} bits does not fit the {lw}-bit value it is assigned to"
                    );
                    self.diag(Code::StreamWidth, span, message);
                }
            }
            SyntaxKind::ParenExpr | SyntaxKind::ConditionalExpr if takes_type(r, lty) => {
                let skip = usize::from(r.kind() == SyntaxKind::ConditionalExpr);
                for x in ast::exprs(r).collect::<Vec<_>>().iter().skip(skip) {
                    self.shape_check(env, lty, x, span);
                }
            }
            SyntaxKind::ConcatExpr => {
                let Some(items) = self.array_items(env, r, lty) else {
                    return;
                };
                let Some(&dim) = lty.unpacked.first() else {
                    return;
                };
                let mut given = 0usize;
                for (x, array) in items {
                    given += match array {
                        Some(t) if t.resizable => return,
                        Some(t) => t.unpacked.first().map_or(1, |&d| dim_size(d) as usize),
                        None if self.is_unknown_type(env, &x) => return,
                        None => 1,
                    };
                }
                let want = dim_size(dim) as usize;
                if given != want {
                    let given = values(given);
                    let message = format!("array concatenation has {given} for {want} elements");
                    self.diag(Code::PatternCount, span, message);
                }
            }
            SyntaxKind::AssignPatternExpr => self.check_pattern(env, lty, r, span),
            _ => {}
        }
    }

    /// Whether `x` refers to something whose type is not known.
    fn is_unknown_type(&mut self, env: &Env, x: &SyntaxNode) -> bool {
        use SyntaxKind::*;
        matches!(
            x.kind(),
            NameExpr | MemberExpr | SelectExpr | CallExpr | StreamingExpr
        ) && self.expr_ty(env, x).is_none()
    }

    /// LRM 6.5: a variable written by a continuous assignment or an output
    /// port has no other driver.
    pub(crate) fn check_var_drivers(&mut self, id: InstanceId) {
        let inst = &self.instances[id];
        let width = |s: SignalId| {
            self.instances[s.instance()]
                .signals
                .get(s.index())
                .map_or(0, |x| x.ty.width())
        };
        // (signal, low bit, high bit, continuous, span, source)
        let mut writes = Vec::new();
        for (k, p) in inst.processes.iter().enumerate() {
            if matches!(p.kind, ProcessKind::Initial | ProcessKind::Final) {
                continue;
            }
            let continuous = p.kind == ProcessKind::Continuous;
            let mut out = Vec::new();
            targets(&p.body, &mut out);
            for (e, span) in out {
                if let Some((s, lo, w)) = written(e, &width).filter(|w| w.0.instance() == id) {
                    writes.push((s.index(), lo, lo.saturating_add(w), continuous, span, k));
                }
            }
        }
        let base = inst.processes.len();
        for (j, &c) in inst.children.iter().enumerate() {
            let child = &self.instances[c];
            if child.kind == InstanceKind::Blackbox {
                continue;
            }
            for (conn, port, _) in connected(child) {
                let out =
                    port.is_some_and(|p| matches!(p.direction, Direction::Out | Direction::InOut));
                let Some(e) = conn.expr.as_ref().filter(|_| out) else {
                    continue;
                };
                for part in concat_parts(e) {
                    if let Some((s, lo, w)) = written(part, &width).filter(|w| w.0.instance() == id)
                    {
                        writes.push((
                            s.index(),
                            lo,
                            lo.saturating_add(w),
                            true,
                            conn.span,
                            base + j,
                        ));
                    }
                }
            }
        }
        writes.sort_by_key(|w| (w.0, w.1));
        let mut found = Vec::new();
        for writes in writes.chunk_by(|a, b| a.0 == b.0) {
            let var = inst.signals.get(writes[0].0);
            let Some(var) = var.filter(|s| s.kind == SignalKind::Var) else {
                continue;
            };
            if writes.iter().all(|w| w.5 == writes[0].5) {
                continue;
            }
            for (i, a) in writes.iter().enumerate() {
                let mut later = writes[i + 1..].iter();
                if let Some(b) = later.find(|b| b.1 < a.2 && b.5 != a.5 && (a.3 || b.3)) {
                    let at = if a.3 { a.4 } else { b.4 };
                    found.push((at, var.name.clone()));
                }
            }
        }
        for (span, name) in found {
            let message = format!("variable '{name}' has a continuous driver and another driver");
            self.diag(Code::VarDrivers, Some(span), message);
        }
    }

    /// LRM 28.10, 28.12: a `pullup`, `pulldown` or weak driver gives way to
    /// any other driver, so its value counts only on a net that has none.
    pub(crate) fn weak_pulls(&mut self, id: InstanceId) {
        let here = |p: &(InstanceId, Span)| p.0 == id;
        if !self.pulls.iter().any(here) {
            return;
        }
        let pulls: Vec<Span> = self.pulls.iter().filter(|p| here(p)).map(|p| p.1).collect();
        self.pulls.retain(|p| !here(p));
        let inst = &self.instances[id];
        let width = |s: SignalId| {
            self.instances[s.instance()]
                .signals
                .get(s.index())
                .map_or(0, |x| x.ty.width())
        };
        // (source, signal, low bit, high bit)
        let mut driven: Vec<(usize, SignalId, u32, u32)> = Vec::new();
        let mut add = |k: usize, e: &Expr| {
            for part in concat_parts(e) {
                driven
                    .extend(written(part, &width).map(|(s, l, w)| (k, s, l, l.saturating_add(w))));
            }
        };
        for (k, p) in inst.processes.iter().enumerate() {
            let mut out = Vec::new();
            targets(&p.body, &mut out);
            out.into_iter().for_each(|(e, _)| add(k, e));
        }
        for &c in &inst.children {
            let child = &self.instances[c];
            for (conn, port, _) in connected(child) {
                let input = port.is_some_and(|p| p.direction == Direction::In)
                    && child.kind != InstanceKind::Blackbox;
                if let Some(e) = conn.expr.as_ref().filter(|_| !input) {
                    add(usize::MAX, e);
                }
            }
        }
        let joined = |s: SignalId| {
            let mut nets = inst.joined.iter().flat_map(|j| j.sides.iter().flatten());
            nets.any(|e| written(e, &width).is_some_and(|w| w.0 == s))
        };
        let outside = |s: SignalId| {
            let name = inst.signals.get(s.index()).map(|x| &x.name);
            name.and_then(|n| inst.port(n))
                .is_some_and(|p| matches!(p.direction, Direction::In | Direction::InOut))
                || joined(s)
        };
        let weak: Vec<usize> = (0..inst.processes.len())
            .filter(|&k| pulls.contains(&inst.processes[k].span))
            .filter(|&k| {
                driven.iter().filter(|d| d.0 == k).any(|own| {
                    let clash = |d: &(usize, SignalId, u32, u32)| {
                        d.0 != k && d.1 == own.1 && d.2 < own.3 && own.2 < d.3
                    };
                    outside(own.1) || driven.iter().any(clash)
                })
            })
            .collect();
        for k in weak {
            let p = &mut self.instances[id].processes[k];
            let span = p.span;
            let mut what = "pull";
            if let Stmt::Assign { rhs, .. } = &mut p.body {
                let off = Expr {
                    kind: ExprKind::Const(LogicVec::fill(rhs.width, Bit::Z)),
                    ..rhs.clone()
                };
                let value = Expr {
                    kind: std::mem::replace(&mut rhs.kind, ExprKind::Opaque(Vec::new())),
                    ..rhs.clone()
                };
                let mut parts = vec![off];
                if !matches!(value.kind, ExprKind::Const(_)) {
                    what = "weak driver";
                    parts.push(value);
                }
                rhs.kind = ExprKind::Opaque(parts);
            }
            let message = format!(
                "{what} on a net with other drivers is not followed, \
                 what the net is without them is unknown"
            );
            self.diag(Code::Unfollowed, Some(span), message);
        }
    }

    /// LRM 13.4.1: a void function returns no value.
    pub(crate) fn void_return(&mut self, f: &SyntaxNode) {
        let void = ast::child(f, SyntaxKind::DataType)
            .and_then(|dt| ast::first_token(&dt))
            .is_some_and(|t| t.kind() == SyntaxKind::KwVoid);
        if !void {
            return;
        }
        let returns: Vec<SyntaxNode> = f
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::ReturnStmt && ast::has_expr(n))
            .collect();
        let name = ast::name_of(f).unwrap_or_default();
        for r in returns {
            let span = self.lib.span(&r);
            let message = format!("void function '{name}' returns a value");
            self.diag(Code::VoidReturn, span, message);
        }
    }

    pub(crate) fn missing(&mut self, e: &SyntaxNode, msg: String) {
        let span = self.lib.span(e);
        self.diag(Code::Undeclared, span, msg);
    }

    /// Checks an expression that is read. Returns whether every name in it
    /// resolved to a value, so that its width is meaningful.
    pub(crate) fn rvalue(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        use SyntaxKind::*;
        if crate::scope::item_use(env, e).is_some() {
            return true;
        }
        if e.kind() == ConditionalExpr {
            let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
            if let (Some(c), Some(a), Some(b)) = (sub.first(), sub.get(1), sub.get(2)) {
                if crate::pattern::has_matches(c) {
                    let names = self.bound_names(env, c);
                    let mut inner = env.clone();
                    push_names(&mut inner, names);
                    let ok = self.rvalue(&inner, c);
                    let ok = self.rvalue(&inner, a) && ok;
                    return self.rvalue(env, b) && ok;
                }
            }
        }
        if e.kind() == CallExpr {
            if let Some((base, at, with)) = self
                .method_call(env, e)
                .and_then(|m| self.with_scope(env, &m).map(|(at, w)| (m.base, at, w)))
            {
                let ok = self.rvalue(env, &base);
                return self.rvalue(&at, &with) && ok;
            }
        }
        if e.kind() == ReplicationExpr {
            let positive = |v: &Value| v.as_i64().is_some_and(|n| n > 0);
            let count = ast::first_expr(e).and_then(|n| self.try_const(env, &n));
            if let Some(count) = count.filter(|v| !positive(v) && !self.is_dead(env, e)) {
                self.bad_count(e, &count);
            }
        }
        match e.kind() {
            LiteralExpr => true,
            Error => false,
            NameExpr | MemberExpr | SelectExpr => {
                let mut ok = true;
                if e.kind() == SelectExpr {
                    for x in ast::exprs(e).skip(1) {
                        ok &= self.rvalue(env, &x);
                    }
                    self.select_width(env, e);
                }
                if let Some(base) = ast::first_expr(e) {
                    if e.kind() != NameExpr && crate::scope::item_use(env, &base).is_some() {
                        return ok;
                    }
                }
                match self.resolve(env, e) {
                    None => {
                        self.undeclared(env, e);
                        false
                    }
                    Some(Res::Missing(m)) => {
                        self.missing(e, m);
                        false
                    }
                    Some(Res::Signal { .. } | Res::Const(_) | Res::Type) => ok,
                    Some(_) => false,
                }
            }
            CallExpr => {
                let mut ok = true;
                match e.children().next() {
                    Some(callee) if callee.kind() == NameExpr => match self.resolve(env, &callee) {
                        Some(Res::Func) => self.enum_args(env, e),
                        None => {
                            let segs = ast::path_segments(&callee);
                            if let [name] = segs.as_slice() {
                                let span = self.lib.span(&callee);
                                if !self.is_dpi(name) {
                                    self.unresolved(env, name, "function", span);
                                }
                            }
                            ok = false;
                        }
                        Some(Res::Missing(m)) => {
                            self.missing(&callee, m);
                            ok = false;
                        }
                        Some(_) => ok = false,
                    },
                    _ => ok = false,
                }
                if let Some(list) = ast::child(e, ArgList) {
                    for a in list.children() {
                        for x in ast::exprs(&a) {
                            ok &= self.rvalue(env, &x);
                        }
                    }
                }
                ok
            }
            SystemCallExpr => {
                let mut ok = true;
                if let Some(list) = ast::child(e, ArgList) {
                    for a in list.children() {
                        for x in ast::exprs(&a) {
                            ok &= self.rvalue(env, &x);
                        }
                    }
                }
                ok
            }
            CastExpr
                if ast::last_expr(e)
                    .as_ref()
                    .is_some_and(|x| x.kind() == AssignPatternExpr) =>
            {
                let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                let mut ok = true;
                for x in &sub {
                    ok &= self.rvalue(env, x) || x.kind() == AssignPatternExpr;
                }
                if ok {
                    match (self.cast_target(env, e), sub.as_slice()) {
                        (Some(CastTo::Ty(ty)), [.., x]) => {
                            self.shape_check(env, &ty, x, self.lib.span(e));
                        }
                        (_, [name, _]) => {
                            self.unknown_type(env, name, &ast::path_segments(name));
                        }
                        _ => {}
                    }
                }
                ok
            }
            TypeRefExpr => {
                let operand = ast::child(e, DataType);
                let mut operands = operand.iter().flat_map(ast::exprs);
                operands.all(|x| self.rvalue(env, &x))
            }
            AssignPatternExpr => {
                for c in e.children() {
                    match c.kind() {
                        PatternItem => {
                            let ex: Vec<SyntaxNode> = ast::exprs(&c).collect();
                            if ast::has_token(&c, Colon) {
                                if let Some(v) = ex.last() {
                                    self.rvalue(env, v);
                                }
                            } else {
                                for x in &ex {
                                    self.rvalue(env, x);
                                }
                            }
                        }
                        k if ast::is_expr(k) => {
                            self.rvalue(env, &c);
                        }
                        _ => {}
                    }
                }
                false
            }
            _ => {
                let mut ok = true;
                for c in ast::exprs(e) {
                    ok &= self.rvalue(env, &c);
                }
                ok
            }
        }
    }

    /// Checks an expression that is driven. Returns whether it resolved to
    /// signals, so that its width is meaningful.
    fn lvalue(&mut self, env: &Env, e: &SyntaxNode, continuous: bool) -> bool {
        use SyntaxKind::*;
        match e.kind() {
            NameExpr | MemberExpr | SelectExpr => {
                let mut ok = true;
                if e.kind() == SelectExpr {
                    for x in ast::exprs(e).skip(1) {
                        ok &= self.rvalue(env, &x);
                    }
                    self.select_width(env, e);
                }
                match self.resolve(env, e) {
                    None => {
                        let segs = ast::path_segments(e);
                        match (e.kind(), segs.as_slice(), continuous) {
                            (NameExpr, [name], true) => {
                                let span = self.lib.span(e);
                                self.implicit_net(env, name, span);
                            }
                            _ => self.undeclared(env, e),
                        }
                        false
                    }
                    Some(Res::Missing(m)) => {
                        self.missing(e, m);
                        false
                    }
                    Some(Res::Signal { dir, .. }) => {
                        if let Some((Direction::In, mp)) = dir {
                            let member = first_member(e).unwrap_or_default();
                            let span = self.lib.span(e);
                            self.diag(
                                Code::ModportDir,
                                span,
                                format!(
                                    "'{member}' is an input of modport '{mp}' and cannot be driven"
                                ),
                            );
                        }
                        ok
                    }
                    Some(_) => false,
                }
            }
            ConcatExpr | AssignPatternExpr | StreamingExpr | ParenExpr => {
                let mut ok = true;
                for c in ast::exprs(e) {
                    ok &= self.lvalue(env, &c, continuous);
                }
                ok && e.kind() != AssignPatternExpr && e.kind() != StreamingExpr
            }
            CastExpr => match crate::pattern::target_pattern(e) {
                Some(pattern) => self.lvalue(env, &pattern, continuous),
                None => self.rvalue(env, e),
            },
            _ => self.rvalue(env, e),
        }
    }

    fn implicit_net(&mut self, env: &Env, name: &str, span: Option<verilox_span::Span>) {
        let none = self.stack.last().is_some_and(|s| s.nettype_none);
        if none || self.ambiguous(env, name).is_some() {
            self.unresolved(env, name, "identifier", span);
            return;
        }
        self.diag(
            Code::ImplicitNet,
            span,
            format!("implicit net '{name}' declared"),
        );
        self.declare_signal(
            env,
            name,
            SignalKind::Net,
            Ty::logic(1, false),
            span,
            DeclFrom::Implicit,
        );
        let def = self.current().map(|id| &self.instances[id].definition);
        let def = def.and_then(|d| self.lib.find(d));
        match def.map(|d| d.default_nettype.as_str()) {
            Some("wor" | "trior") => self.note_wired(env, name, Some(true)),
            Some("wand" | "triand") => self.note_wired(env, name, Some(false)),
            Some(net @ ("tri0" | "tri1")) => self.undriven_value(net, span),
            _ => {}
        }
    }

    /// Declares the implicit nets that continuous assignments drive in
    /// `nodes`, for the generate blocks after them. `declared` tells which
    /// names have a declaration.
    pub(crate) fn assigned_nets(
        &mut self,
        env: &Env,
        nodes: &[SyntaxNode],
        declared: impl Fn(&str) -> bool,
    ) {
        use SyntaxKind::*;
        let assigns = nodes.iter().filter(|n| n.kind() == ContinuousAssign);
        for item in assigns.flat_map(|a| ast::children(a, AssignItem).collect::<Vec<_>>()) {
            let mut targets: Vec<SyntaxNode> = ast::first_expr(&item).into_iter().collect();
            while let Some(t) = targets.pop() {
                match (t.kind(), ast::path_segments(&t).as_slice()) {
                    (ConcatExpr | ParenExpr, _) => targets.extend(ast::exprs(&t)),
                    (NameExpr, [name]) if self.lookup(env, name).is_none() && !declared(name) => {
                        self.implicit_net(env, name, self.lib.span(&t));
                    }
                    _ => {}
                }
            }
        }
    }

    /// A port connection expression: simple undeclared names in it become
    /// implicit nets (LRM 6.10).
    fn connection_expr(&mut self, env: &Env, x: &SyntaxNode) -> bool {
        let names = x.descendants().filter(|n| n.kind() == SyntaxKind::NameExpr);
        for n in names.filter(|n| n == x || stands_alone(n)) {
            let segs = ast::path_segments(&n);
            if let [name] = segs.as_slice() {
                if self.resolve(env, &n).is_none() {
                    let span = self.lib.span(&n);
                    self.implicit_net(env, name, span);
                    if n == *x {
                        return false;
                    }
                }
            }
        }
        self.rvalue(env, x)
    }

    pub(crate) fn check_connections(
        &mut self,
        env: &Env,
        hier: &SyntaxNode,
        conns: &HashMap<String, Conn>,
        child: InstanceId,
        count: usize,
        inst: &str,
    ) {
        self.repetitions(env, hier);
        let ports = self.instances[child].ports.clone();
        let hspan = self.lib.span(hier);
        for p in &ports {
            if p.direction == Direction::Interface {
                continue;
            }
            let unconnected = |me: &mut Self| {
                let driven = me.instances[child].open_input(p).is_some();
                if p.direction == Direction::In && !driven {
                    me.diag(
                        Code::Unconnected,
                        hspan,
                        format!("input '{}' of '{inst}' is unconnected", p.name),
                    );
                }
            };
            let conn = conns.get(&p.name);
            if let (Some(c), Some(_)) = (conn, self.instances[child].pull_of(&p.name)) {
                let variable = |x: &SyntaxNode| !self.is_const(env, x);
                if c.implicit || c.expr.as_ref().is_some_and(variable) {
                    self.lost_pull(child, p);
                }
            }
            match conn {
                None if self.instances[child].default_of(&p.name).is_some() => {}
                None => unconnected(self),
                Some(c) => match (&c.expr, c.implicit) {
                    (Some(x), _) => {
                        // Supply pins that are declared inout are often tied to
                        // a constant.
                        let tied = p.direction == Direction::InOut && self.is_const(env, x);
                        if matches!(p.direction, Direction::Out | Direction::InOut) && !tied {
                            self.constant_target(env, x);
                        }
                        let known = self.connection_expr(env, x);
                        if let (1, Direction::In, Some(ty)) = (count, p.direction, &p.ty) {
                            self.shape_check(env, ty, x, c.span);
                        }
                        if known {
                            if count == 1 {
                                self.enum_port(env, x, p, c.span);
                            }
                            self.port_width(env, x, p, count, inst, c.span);
                        }
                    }
                    (None, true) => match self.lookup(env, &p.name) {
                        Some(Sym::Signal { ty, .. }) => {
                            self.object_width(&ty, p, count, inst, c.span);
                        }
                        // LRM 23.3.2.2: as `.port(port)`.
                        Some(Sym::Const { ty, .. }) if p.direction == Direction::In => {
                            self.object_width(&ty, p, count, inst, c.span);
                        }
                        _ => self.no_implicit_signal(&p.name, c.span),
                    },
                    (None, false) => unconnected(self),
                },
            }
        }
    }

    /// Reports an input port whose net type gives it a value while nothing
    /// drives what it is connected to.
    pub(crate) fn lost_pull(&mut self, id: InstanceId, port: &Port) {
        let Some(high) = self.instances[id].pull_of(&port.name) else {
            return;
        };
        self.undriven_value(pull_name(high), Some(port.span));
    }

    fn warn_port_width(&mut self, p: &Port, have: u64, want: u64, inst: &str, span: Option<Span>) {
        let message = format!(
            "port '{}' of '{inst}' is {want} bits wide but is connected to {have} bits",
            p.name
        );
        self.diag(Code::PortWidth, span, message);
    }

    /// Compares the port with a whole object of type `ty` connected to it.
    fn object_width(&mut self, ty: &Ty, p: &Port, count: usize, inst: &str, span: Option<Span>) {
        let Some(pty) = &p.ty else { return };
        let (have, want) = (total_bits(ty), total_bits(pty));
        // LRM 23.3.3.5: one for all elements of an instance array is split.
        let split = count > 1 && have == want.saturating_mul(count as u64);
        if (have != want || ty.width() != pty.width()) && !split {
            self.warn_port_width(p, have, want, inst, span);
        }
    }

    pub(crate) fn no_implicit_signal(&mut self, port: &str, span: Option<Span>) {
        let message = format!("no signal '{port}' for the implicit connection of port '{port}'");
        self.diag(Code::Undeclared, span, message);
    }

    fn port_width(
        &mut self,
        env: &Env,
        x: &SyntaxNode,
        p: &Port,
        count: usize,
        inst: &str,
        span: Option<verilox_span::Span>,
    ) {
        let Some(pty) = p.ty.as_ref().filter(|ty| !takes_type(x, ty)) else {
            return;
        };
        if x.kind() == SyntaxKind::StreamingExpr && p.direction == Direction::In {
            return self.shape_check(env, pty, x, span);
        }
        let et = self.expr_ty(env, x);
        let warn = |me: &mut Self, have, want| me.warn_port_width(p, have, want, inst, span);
        if !pty.unpacked.is_empty() || et.as_ref().is_some_and(|t| !t.unpacked.is_empty()) {
            if let Some(et) = et {
                self.object_width(&et, p, count, inst, span);
            }
            return;
        }
        if !pty.is_integral() || et.as_ref().is_some_and(|t| !t.is_integral()) {
            return;
        }
        let pw = u64::from(pty.width());
        if let Some(v) = self.try_const(env, x) {
            if let Value::Logic(l) = v {
                if u64::from(min_bits(&l)) > pw {
                    warn(self, u64::from(l.width()), pw);
                }
            }
            return;
        }
        let ss = u64::from(self.shape(env, x).width);
        if count > 1 && ss == pw.saturating_mul(count as u64) {
            return;
        }
        let eff = self.eff_width(env, x).map_or(ss, u64::from);
        if eff > pw || ss < pw {
            warn(self, ss, pw);
        }
    }

    /// The width warnings of a function or task, whose arguments can have
    /// any value.
    pub(crate) fn body_widths(&mut self, f: &SyntaxNode, frames: Vec<FrameId>) {
        let ret = (f.kind() == SyntaxKind::FunctionDecl)
            .then(|| self.function_return_ty(&frames, f))
            .filter(|t| t.width() > 0);
        let mut env = Env {
            frames,
            ..Env::default()
        };
        let formals = self.formals(&env, f).into_iter().map(|f| (f.name, f.ty));
        let result = ast::name_of(f).zip(ret.clone());
        let names = formals.chain(result).collect();
        push_names(&mut env, names);
        let unit = std::mem::replace(&mut self.cur_unit, self.lib.unit_of(f));
        let outer = std::mem::replace(&mut self.fn_result, ret);
        let mark = self.diags.len();
        for item in body_items(f) {
            self.block_item(&mut env, &item);
        }
        let found = self.diags.split_off(mark);
        let widths = found.into_iter().filter(|d| d.code == Code::WidthTrunc);
        self.diags.extend(widths);
        self.fn_result = outer;
        self.cur_unit = unit;
    }

    fn block_item(&mut self, env: &mut Env, c: &SyntaxNode) {
        use SyntaxKind::*;
        match c.kind() {
            DataDecl => {
                self.local_decl(env, c);
                self.initializer_widths(env, c);
            }
            ParamDecl => self.local_param(env, c),
            TypedefDecl => self.local_typedef(env, c),
            ImportDecl | LetDecl => self.local_names(env, c),
            Name | EndLabel | Attribute => {}
            _ => self.stmt(env, c),
        }
    }

    fn initializer_widths(&mut self, env: &Env, decl: &SyntaxNode) {
        for d in ast::children(decl, SyntaxKind::Declarator) {
            let declared = ast::name_of(&d).and_then(|n| self.lookup(env, &n));
            let value = ast::last_expr(&d).filter(|_| ast::has_token(&d, SyntaxKind::Eq));
            if let (Some(Sym::Signal { ty, .. }), Some(r)) = (declared, value) {
                if self.rvalue(env, &r) {
                    let span = self.lib.span(&d);
                    self.width_check(env, &ty, &r, span);
                }
            }
        }
    }

    fn stmt(&mut self, env: &mut Env, s: &SyntaxNode) {
        use SyntaxKind::*;
        match s.kind() {
            SeqBlock | ParBlock => {
                env.locals.push(Frame::default());
                for c in s.children() {
                    self.block_item(env, &c);
                }
                env.locals.pop();
            }
            AssignStmt => {
                let ex: Vec<SyntaxNode> = ast::exprs(s).collect();
                let (Some(l), Some(r)) = (ex.first(), ex.last()) else {
                    return;
                };
                if ex.len() < 2 {
                    return;
                }
                let op = ast::token_kinds(s).find(|k| is_assign_op(*k));
                let lok = self.lvalue(env, l, false);
                let rok = self.rvalue(env, r);
                if lok {
                    self.proc_net(env, l);
                    if let (Some(Eq | Le), Some(t)) = (op, self.expr_ty(env, l)) {
                        let span = self.span_of(s);
                        self.shape_check(env, &t, r, span);
                    }
                }
                if lok && rok {
                    if let Some(lty) = self.expr_ty(env, l) {
                        let span = self.span_of(s);
                        let compound = !matches!(op, Some(Eq | Le));
                        self.enum_assign(env, &lty, r, compound, span);
                        if !compound {
                            self.width_check(env, &lty, r, span);
                        }
                    }
                }
            }
            ExprStmt => {
                for x in ast::exprs(s) {
                    self.expr_stmt(env, &x);
                }
            }
            ProcAssignStmt => {
                let ex: Vec<SyntaxNode> = ast::exprs(s).collect();
                if let Some(l) = ex.first() {
                    self.lvalue(env, l, false);
                }
                for r in ex.iter().skip(1) {
                    self.rvalue(env, r);
                }
            }
            ForStmt => {
                env.locals.push(Frame::default());
                for c in s.children() {
                    match c.kind() {
                        ForInit => self.for_init(env, &c),
                        IncDecExpr | AssignExpr => self.expr_stmt(env, &c),
                        k if ast::is_expr(k) => {
                            self.rvalue(env, &c);
                        }
                        _ => self.stmt(env, &c),
                    }
                }
                env.locals.pop();
            }
            ForeachStmt => {
                env.locals.push(Frame::default());
                for c in s.children() {
                    if c.kind() == ForeachVars {
                        let mut first = true;
                        for v in c.children() {
                            if first && ast::is_expr(v.kind()) {
                                self.rvalue(env, &v);
                                first = false;
                                continue;
                            }
                            let name = ast::name_text(&v).or_else(|| ast::path_segments(&v).pop());
                            if let (Some(n), Some(f)) = (name, env.locals.last_mut()) {
                                f.names.insert(
                                    n,
                                    Sym::Signal {
                                        ty: Ty::int().into(),
                                        id: None,
                                    },
                                );
                            }
                        }
                    } else {
                        self.stmt(env, &c);
                    }
                }
                env.locals.pop();
            }
            TimingStmt => {
                for c in s.children() {
                    match c.kind() {
                        EventControl => {
                            for x in c.descendants().filter(|n| {
                                ast::is_expr(n.kind())
                                    && n.parent().is_some_and(|p| {
                                        matches!(p.kind(), EventExpr | EventControl)
                                    })
                            }) {
                                self.rvalue(env, &x);
                            }
                        }
                        DelayControl => {}
                        _ => self.stmt(env, &c),
                    }
                }
            }
            IfStmt
                if ast::first_expr(s)
                    .as_ref()
                    .is_some_and(crate::pattern::has_matches) =>
            {
                let cond = ast::first_expr(s);
                let names = cond
                    .as_ref()
                    .map(|c| self.bound_names(env, c))
                    .unwrap_or_default();
                push_names(env, names);
                if let Some(c) = &cond {
                    self.rvalue(env, c);
                }
                let mut branches = s
                    .children()
                    .filter(|c| !ast::is_expr(c.kind()) && c.kind() != Attribute);
                if let Some(then) = branches.next() {
                    self.stmt(env, &then);
                }
                env.locals.pop();
                for b in branches {
                    self.stmt(env, &b);
                }
            }
            CaseStmt if ast::has_token(s, KwMatches) => {
                let Some(sel) = ast::first_expr(s) else {
                    return;
                };
                self.rvalue(env, &sel);
                let ty = self.selector_ty(env, &sel);
                for item in ast::children(s, CaseItem) {
                    let mut names = Vec::new();
                    let mut parts = item
                        .children()
                        .filter(|c| crate::pattern::is_pattern(c.kind()));
                    if let Some(p) = parts.next() {
                        self.pattern_vars(&p, &ty, &mut names);
                    }
                    push_names(env, names);
                    for g in parts {
                        self.rvalue(env, &g);
                    }
                    for c in item
                        .children()
                        .filter(|c| !crate::pattern::is_pattern(c.kind()) && c.kind() != Attribute)
                    {
                        self.stmt(env, &c);
                    }
                    env.locals.pop();
                }
            }
            ReturnStmt => {
                if let Some(x) = ast::first_expr(s) {
                    let known = self.rvalue(env, &x);
                    if let (true, Some(ty)) = (known, self.fn_result.clone()) {
                        let span = self.span_of(s);
                        self.width_check(env, &ty, &x, span);
                    }
                }
            }
            IfStmt | CaseStmt | WhileStmt | DoWhileStmt | RepeatStmt | ForeverStmt | WaitStmt
            | LabeledStmt | CaseItem => {
                for c in s.children() {
                    if ast::is_expr(c.kind()) {
                        self.rvalue(env, &c);
                    } else {
                        self.stmt(env, &c);
                    }
                }
            }
            _ => {}
        }
    }

    fn expr_stmt(&mut self, env: &mut Env, x: &SyntaxNode) {
        match x.kind() {
            SyntaxKind::IncDecExpr => {
                if let Some(t) = ast::first_expr(x).as_ref() {
                    if self.lvalue(env, t, false) {
                        self.proc_net(env, t);
                        self.enum_step(env, t, x);
                    }
                }
            }
            SyntaxKind::AssignExpr => {
                let ex: Vec<SyntaxNode> = ast::exprs(x).collect();
                let lok = ex.first().is_some_and(|l| self.lvalue(env, l, false));
                let mut rok = true;
                for r in ex.iter().skip(1) {
                    rok &= self.rvalue(env, r);
                }
                if let (true, Some(l), Some(r)) = (lok, ex.first(), ex.get(1)) {
                    self.proc_net(env, l);
                    if let (true, Some(lty)) = (rok, self.expr_ty(env, l)) {
                        let op = ast::token_kinds(x).find(|k| is_assign_op(*k));
                        let span = self.span_of(x);
                        self.enum_assign(env, &lty, r, !matches!(op, Some(SyntaxKind::Eq)), span);
                    }
                }
            }
            _ => {
                self.rvalue(env, x);
            }
        }
    }

    fn for_init(&mut self, env: &mut Env, c: &SyntaxNode) {
        let ex: Vec<SyntaxNode> = ast::exprs(c).collect();
        if let Some(dt) = ast::for_init_type(c) {
            let ty = self.resolve_type(env, &dt);
            for x in &ex {
                self.rvalue(env, x);
            }
            if let (Some(n), Some(f)) = (ast::name_of(c), env.locals.last_mut()) {
                f.names.insert(
                    n,
                    Sym::Signal {
                        ty: ty.into(),
                        id: None,
                    },
                );
            }
        } else if let (Some(l), Some(r)) = (ex.first(), ex.get(1)) {
            self.lvalue(env, l, false);
            self.rvalue(env, r);
        }
    }

    pub(crate) fn local_decl(&mut self, env: &mut Env, c: &SyntaxNode) {
        let ty = match ast::child(c, SyntaxKind::DataType) {
            Some(dt) => self.resolve_type(env, &dt),
            None => Ty::logic(1, false),
        };
        let automatic = !ast::has_token(c, SyntaxKind::KwStatic)
            && (ast::has_token(c, SyntaxKind::KwAutomatic) || crate::inline::is_automatic(c));
        for d in ast::children(c, SyntaxKind::Declarator) {
            for x in ast::exprs(&d) {
                self.rvalue(env, &x);
            }
            let Some(n) = ast::name_of(&d).filter(|n| !types_argument(c, n)) else {
                continue;
            };
            let t = self.with_unpacked(env, &d, ty.clone());
            if let Some(r) = ast::last_expr(&d) {
                let span = self.lib.span(&d);
                self.shape_check(env, &t, &r, span);
            }
            if let Some(f) = env.locals.last_mut() {
                f.automatic.extend(automatic.then(|| n.clone()));
                f.names.insert(
                    n,
                    Sym::Signal {
                        ty: t.into(),
                        id: None,
                    },
                );
            }
        }
    }

    pub(crate) fn local_param(&mut self, env: &mut Env, c: &SyntaxNode) {
        let dt = ast::child(c, SyntaxKind::DataType);
        let declared = self.param_type(env, dt.as_ref());
        for pa in ast::children(c, SyntaxKind::ParamAssign) {
            let Some(n) = ast::name_of(&pa) else { continue };
            let Some(x) = ast::last_expr(&pa) else {
                continue;
            };
            let declared = self.with_dims(env, &pa, declared.clone());
            let (value, ty) = self.param_value(env, &x, &declared);
            if let Some(f) = env.locals.last_mut() {
                f.names.insert(n, Sym::constant(value, ty));
            }
        }
    }

    /// An import or a let in a block.
    pub(crate) fn local_names(&mut self, env: &mut Env, c: &SyntaxNode) {
        if c.kind() == SyntaxKind::ImportDecl {
            return self.local_import(env, c);
        }
        self.has_lets = true;
        let (node, frames) = (c.clone(), env.frames.clone());
        if let Some((f, n)) = env.locals.last_mut().zip(ast::name_of(c)) {
            f.names.insert(n, Sym::Func { node, frames });
        }
    }

    pub(crate) fn local_typedef(&mut self, env: &mut Env, c: &SyntaxNode) {
        let (Some(n), Some(dt)) = (ast::name_of(c), ast::child(c, SyntaxKind::DataType)) else {
            return;
        };
        let ty = self.resolve_type(env, &dt);
        let ty = self.with_unpacked(env, c, ty);
        self.local_enum(env, &dt, &ty);
        if let Some(f) = env.locals.last_mut() {
            f.names.insert(n, Sym::Type(ty.into()));
        }
    }

    /// Declares the constants of the enum written in `dt` as locals.
    pub(crate) fn local_enum(&mut self, env: &mut Env, dt: &SyntaxNode, ty: &Ty) {
        if ast::child(dt, SyntaxKind::EnumType).is_none() {
            return;
        }
        let mut elem = ty.clone();
        elem.unpacked.clear();
        let elem = Rc::new(elem);
        let Some(f) = env.locals.last_mut() else {
            return;
        };
        for (n, v) in ty.enum_values.iter() {
            let sym = Sym::constant(Value::Logic(v.clone()), Rc::clone(&elem));
            f.names.insert(n.clone(), sym);
        }
    }
}
