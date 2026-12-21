// SPDX-License-Identifier: Apache-2.0
//! Tagged union values (LRM 11.9) and pattern matching (LRM 12.6).

use std::rc::Rc;

use verilox_const::{Bit, LogicVec};
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab::Elab;
use crate::ir::{BinaryOp, CaseKind, Expr, ExprKind, Qualifier, Stmt};
use crate::lower::{case_kind, flatten, qualifier, slice_expr, total_width};
use crate::scope::{Env, ItemArg};
use crate::ty::{Ty, Value};

pub(crate) fn is_pattern(k: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        k,
        VarPattern | WildcardPattern | TaggedPattern | StructPattern
    ) || ast::is_expr(k)
}

/// The tag and type of the member a `tagged` expression or pattern names.
fn tagged_member(ty: &Ty, node: &SyntaxNode) -> Option<(u64, Ty)> {
    let name = ast::name_of(node)?;
    let k = ty.members.iter().position(|m| m.name == name)?;
    Some((k as u64, ty.members[k].ty.clone()))
}

/// The sub-pattern of a tagged pattern, or the pattern of a member pattern.
fn inner_pattern(node: &SyntaxNode) -> Option<SyntaxNode> {
    node.children().find(|c| is_pattern(c.kind()))
}

/// The patterns of a struct pattern with the members they match.
fn struct_parts(ty: &Ty, node: &SyntaxNode) -> Vec<(usize, SyntaxNode)> {
    let mut out = Vec::new();
    let mut next = 0;
    for c in node.children() {
        if c.kind() == SyntaxKind::MemberPattern {
            let k = ast::name_of(&c).and_then(|n| ty.members.iter().position(|m| m.name == n));
            if let (Some(k), Some(p)) = (k, inner_pattern(&c)) {
                out.push((k, p));
            }
        } else if is_pattern(c.kind()) {
            if next < ty.members.len() {
                out.push((next, c));
            }
            next += 1;
        }
    }
    out
}

fn konst(v: LogicVec, span: Span) -> Expr {
    Expr {
        width: v.width(),
        signed: false,
        kind: ExprKind::Const(v),
        span,
    }
}

fn binary(op: BinaryOp, a: Expr, b: Expr) -> Expr {
    let span = a.span;
    Expr {
        kind: ExprKind::Binary(op, Box::new(a), Box::new(b)),
        width: 1,
        signed: false,
        span,
    }
}

fn all(conds: Vec<Expr>, span: Span) -> Expr {
    conds
        .into_iter()
        .reduce(|a, b| binary(BinaryOp::LogAnd, a, b))
        .unwrap_or_else(|| konst(LogicVec::from_u64(1, 1, false), span))
}

fn bound(env: &Env, binds: &[ItemArg]) -> Env {
    let mut inner = env.clone();
    Rc::make_mut(&mut inner.items).extend(binds.iter().cloned());
    inner
}

/// Whether an expression holds a `matches` condition.
pub(crate) fn has_matches(e: &SyntaxNode) -> bool {
    match e.kind() {
        SyntaxKind::MatchesExpr => true,
        SyntaxKind::BinaryExpr => {
            ast::operator(e) == Some(SyntaxKind::AmpAmpAmp) && ast::exprs(e).iter().any(has_matches)
        }
        _ => false,
    }
}

impl Elab<'_> {
    /// LRM 7.3.2: the tag in the high bits, the member value right-justified
    /// in the low bits, and the bits between them undefined.
    pub(crate) fn eval_tagged(&mut self, env: &Env, e: &SyntaxNode, ty: &Ty) -> Value {
        let width = total_width(ty).max(1);
        let Some((tag, member)) = tagged_member(ty, e) else {
            return Value::Logic(LogicVec::xs(width));
        };
        let mw = total_width(&member);
        let value = match ast::exprs(e).first() {
            Some(x) if mw > 0 => flatten(&self.eval_to(env, x, &member)),
            _ => None,
        };
        let mut parts = Vec::new();
        if ty.tag_width > 0 {
            parts.push(LogicVec::from_u64(ty.tag_width, tag, false));
        }
        let gap = width.saturating_sub(ty.tag_width).saturating_sub(mw);
        if gap > 0 {
            parts.push(undefined(ty, gap));
        }
        if mw > 0 {
            parts.push(value.unwrap_or_else(|| LogicVec::zeros(mw)));
        }
        let v = LogicVec::concat(&parts).unwrap_or_else(|| LogicVec::xs(width));
        Value::Logic(v)
    }

    pub(crate) fn lower_tagged(&mut self, env: &Env, e: &SyntaxNode, ty: &Ty, dflt: Span) -> Expr {
        let span = self.span_or(e, dflt);
        let width = total_width(ty).max(1);
        let Some((tag, member)) = tagged_member(ty, e) else {
            return self.opaque(env, e, dflt);
        };
        let mw = total_width(&member);
        let mut parts = Vec::new();
        if ty.tag_width > 0 {
            parts.push(konst(LogicVec::from_u64(ty.tag_width, tag, false), span));
        }
        let gap = width.saturating_sub(ty.tag_width).saturating_sub(mw);
        if gap > 0 {
            parts.push(konst(undefined(ty, gap), span));
        }
        if mw > 0 {
            parts.push(match ast::exprs(e).first() {
                Some(x) => self.lower_to(env, x, &member, span),
                None => konst(LogicVec::zeros(mw), span),
            });
        }
        Expr {
            kind: ExprKind::Concat(parts),
            width,
            signed: false,
            span,
        }
    }

    /// The type a `matches` or `case ... matches` selector is matched as.
    pub(crate) fn selector_ty(&mut self, env: &Env, x: &SyntaxNode) -> Ty {
        match self.expr_ty(env, x) {
            Some(t) => t,
            None => {
                let s = self.shape(env, x);
                Ty::logic(s.width, s.signed)
            }
        }
    }

    /// The pattern variables of `pat` matched against a value of type `ty`.
    pub(crate) fn pattern_vars(&mut self, pat: &SyntaxNode, ty: &Ty, out: &mut Vec<(String, Ty)>) {
        match pat.kind() {
            SyntaxKind::VarPattern => out.extend(ast::name_of(pat).map(|n| (n, ty.clone()))),
            SyntaxKind::TaggedPattern => {
                if let (Some((_, m)), Some(p)) = (tagged_member(ty, pat), inner_pattern(pat)) {
                    self.pattern_vars(&p, &m, out);
                }
            }
            SyntaxKind::StructPattern => {
                for (k, p) in struct_parts(ty, pat) {
                    let m = ty.members[k].ty.clone();
                    self.pattern_vars(&p, &m, out);
                }
            }
            _ => {}
        }
    }

    /// The pattern variables a condition or case item binds, for name checks.
    pub(crate) fn bound_names(&mut self, env: &Env, node: &SyntaxNode) -> Vec<(String, Ty)> {
        let mut out = Vec::new();
        match node.kind() {
            SyntaxKind::MatchesExpr => {
                let mut c = node.children();
                if let (Some(sel), Some(pat)) = (c.next(), c.next()) {
                    let ty = self.selector_ty(env, &sel);
                    self.pattern_vars(&pat, &ty, &mut out);
                }
            }
            SyntaxKind::BinaryExpr => {
                for x in ast::exprs(node) {
                    out.extend(self.bound_names(env, &x));
                }
            }
            _ => {}
        }
        out
    }

    /// LRM 12.6: the condition under which `pat` matches `val`, `None` when it
    /// always does, binding its pattern variables in `binds`. Constant
    /// patterns compare with `===`, or with the wildcards of `casez` and
    /// `casex`.
    fn lower_match_pattern(
        &mut self,
        env: &Env,
        pat: &SyntaxNode,
        val: &Expr,
        ty: &Ty,
        kind: CaseKind,
        binds: &mut Vec<ItemArg>,
    ) -> Option<Expr> {
        let span = self.span_or(pat, val.span);
        match pat.kind() {
            SyntaxKind::VarPattern => {
                if let Some(name) = ast::name_of(pat) {
                    binds.push(ItemArg {
                        name,
                        ty: ty.clone(),
                        index: 0,
                        value: None,
                        expr: Some(val.clone()),
                    });
                }
                None
            }
            SyntaxKind::WildcardPattern => None,
            SyntaxKind::TaggedPattern => {
                let Some((tag, member)) = tagged_member(ty, pat) else {
                    return Some(self.opaque(env, pat, span));
                };
                let total = total_width(ty).max(1);
                let mut conds = Vec::new();
                if ty.tag_width > 0 {
                    let t = slice_expr(val, total - ty.tag_width, ty.tag_width);
                    let want = konst(LogicVec::from_u64(ty.tag_width, tag, false), span);
                    conds.push(binary(BinaryOp::CaseEq, t, want));
                }
                if let Some(p) = inner_pattern(pat) {
                    let part = slice_expr(val, 0, total_width(&member).max(1));
                    conds.extend(self.lower_match_pattern(env, &p, &part, &member, kind, binds));
                }
                (!conds.is_empty()).then(|| all(conds, span))
            }
            SyntaxKind::StructPattern => {
                let mut conds = Vec::new();
                for (k, p) in struct_parts(ty, pat) {
                    let m = ty.members[k].clone();
                    let part = slice_expr(val, m.offset, total_width(&m.ty).max(1));
                    conds.extend(self.lower_match_pattern(env, &p, &part, &m.ty, kind, binds));
                }
                (!conds.is_empty()).then(|| all(conds, span))
            }
            _ => {
                let want = self.lower_to(env, pat, ty, span);
                let wild = |b: Bit| match kind {
                    CaseKind::Casez => b == Bit::Z,
                    CaseKind::Casex => !b.is_known(),
                    CaseKind::Case | CaseKind::Inside => false,
                };
                let mask = match &want.kind {
                    ExprKind::Const(v) if (0..v.width()).any(|i| wild(v.get(i))) => {
                        let bits: Vec<Bit> = (0..v.width())
                            .map(|i| if wild(v.get(i)) { Bit::Zero } else { Bit::One })
                            .collect();
                        Some(LogicVec::from_bits(&bits))
                    }
                    _ => None,
                };
                Some(match mask {
                    Some(m) => {
                        let masked = |x: Expr, m: &LogicVec| Expr {
                            width: x.width,
                            signed: false,
                            span: x.span,
                            kind: ExprKind::Binary(
                                BinaryOp::And,
                                Box::new(x),
                                Box::new(konst(m.clone(), span)),
                            ),
                        };
                        binary(BinaryOp::CaseEq, masked(val.clone(), &m), masked(want, &m))
                    }
                    None => binary(BinaryOp::CaseEq, val.clone(), want),
                })
            }
        }
    }

    /// LRM 12.6.2: the condition `e matches p &&& c ...`, with the pattern
    /// variables it binds; later parts see the variables of earlier ones.
    pub(crate) fn lower_cond_predicate(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        dflt: Span,
    ) -> Option<(Expr, Vec<ItemArg>)> {
        if !has_matches(e) {
            return None;
        }
        let mut conds = Vec::new();
        let mut binds = Vec::new();
        self.predicate_parts(env, e, dflt, &mut conds, &mut binds);
        let span = self.span_or(e, dflt);
        Some((all(conds, span), binds))
    }

    fn predicate_parts(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        dflt: Span,
        conds: &mut Vec<Expr>,
        binds: &mut Vec<ItemArg>,
    ) {
        let at = bound(env, binds);
        match e.kind() {
            SyntaxKind::BinaryExpr if ast::operator(e) == Some(SyntaxKind::AmpAmpAmp) => {
                for x in ast::exprs(e) {
                    self.predicate_parts(env, &x, dflt, conds, binds);
                }
            }
            SyntaxKind::MatchesExpr => {
                let mut c = e.children();
                let (Some(sel), Some(pat)) = (c.next(), c.next()) else {
                    return;
                };
                let ty = self.selector_ty(&at, &sel);
                let val = self.lower_expr(&at, &sel, dflt);
                conds.extend(self.lower_match_pattern(&at, &pat, &val, &ty, CaseKind::Case, binds));
            }
            _ => conds.push(self.lower_expr(&at, e, dflt)),
        }
    }

    /// `cond ? a : b` whose condition matches a pattern.
    pub(crate) fn lower_cond_matches(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        dflt: Span,
    ) -> Option<Expr> {
        let sub = ast::exprs(e);
        let (c, a, b) = (sub.first()?, sub.get(1)?, sub.get(2)?);
        let (cond, binds) = self.lower_cond_predicate(env, c, dflt)?;
        let inner = bound(env, &binds);
        let a = self.lower_expr(&inner, a, dflt);
        let b = self.lower_expr(env, b, dflt);
        let (width, signed) = (a.width.max(b.width), a.signed && b.signed);
        Some(Expr {
            kind: ExprKind::Cond(Box::new(cond), Box::new(a), Box::new(b)),
            width,
            signed,
            span: self.span_or(e, dflt),
        })
    }

    /// `if (cond) ...` whose condition matches a pattern.
    pub(crate) fn lower_if_matches(
        &mut self,
        env: &mut Env,
        s: &SyntaxNode,
        cond: &SyntaxNode,
        span: Span,
    ) -> Option<Stmt> {
        let (cond, binds) = self.lower_cond_predicate(env, cond, span)?;
        let branches: Vec<SyntaxNode> = s
            .children()
            .filter(|c| !ast::is_expr(c.kind()) && c.kind() != SyntaxKind::Attribute)
            .collect();
        self.jumps.branches += 1;
        let mut inner = bound(env, &binds);
        let then = match branches.first() {
            Some(b) => self.lower_stmt(&mut inner, b, span),
            None => Stmt::Null,
        };
        let els = branches
            .get(1)
            .map(|b| Box::new(self.lower_stmt(env, b, span)));
        self.jumps.branches -= 1;
        Some(Stmt::If {
            cond,
            then_branch: Box::new(then),
            else_branch: els,
            qualifier: qualifier(s),
        })
    }

    /// LRM 12.6.1: `case (e) matches` runs the first item whose pattern
    /// matches and whose `&&&` condition holds.
    pub(crate) fn lower_case_matches(&mut self, env: &mut Env, s: &SyntaxNode, span: Span) -> Stmt {
        let kind = case_kind(s);
        let Some(selector) = ast::exprs(s).into_iter().next() else {
            return Stmt::Null;
        };
        let ty = self.selector_ty(env, &selector);
        let val = self.lower_expr(env, &selector, span);
        let mut arms = Vec::new();
        let mut default = None;
        self.jumps.branches += 1;
        for item in ast::children(s, SyntaxKind::CaseItem) {
            let body = item
                .children()
                .filter(|c| !is_pattern(c.kind()) && c.kind() != SyntaxKind::Attribute)
                .last();
            if ast::has_token(&item, SyntaxKind::KwDefault) {
                default = Some(match body {
                    Some(b) => self.lower_stmt(env, &b, span),
                    None => Stmt::Null,
                });
                continue;
            }
            let mut parts = item.children().filter(|c| is_pattern(c.kind()));
            let Some(pat) = parts.next() else { continue };
            let mut binds = Vec::new();
            let mut conds: Vec<Expr> = self
                .lower_match_pattern(env, &pat, &val, &ty, kind, &mut binds)
                .into_iter()
                .collect();
            let mut inner = bound(env, &binds);
            if let Some(guard) = parts.next() {
                conds.push(self.lower_expr(&inner, &guard, span));
            }
            let stmt = match body {
                Some(b) => self.lower_stmt(&mut inner, &b, span),
                None => Stmt::Null,
            };
            arms.push((all(conds, span), stmt));
        }
        self.jumps.branches -= 1;
        let q = qualifier(s);
        let chain = arms.into_iter().enumerate().rev().fold(
            default.map(Box::new),
            |rest, (i, (cond, body))| {
                Some(Box::new(Stmt::If {
                    cond,
                    then_branch: Box::new(body),
                    else_branch: rest,
                    qualifier: if i == 0 { q } else { Qualifier::None },
                }))
            },
        );
        chain.map_or(Stmt::Null, |s| *s)
    }
}

/// The undefined bits between the tag and a narrower member: x for a
/// 4-state union, 0 for a 2-state one.
fn undefined(ty: &Ty, width: u32) -> LogicVec {
    if ty.four_state {
        LogicVec::xs(width)
    } else {
        LogicVec::zeros(width)
    }
}
