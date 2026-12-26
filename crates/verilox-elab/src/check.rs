// SPDX-License-Identifier: Apache-2.0
use std::collections::HashMap;
use std::rc::Rc;

use verilox_const::{Bit, LogicVec};
use verilox_diag::Code;
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab::{Conn, DeclFrom, Elab};
use crate::eval::{is_assign_op, select_elem};
use crate::ir::{Expr, ExprKind, ProcessKind, SignalId, Stmt};
use crate::lower::is_relation;
use crate::scope::{Env, Frame, FrameId, ItemUse, Sym};
use crate::ty::{same_values, Base, Ty, Value};
use crate::{Direction, InstanceId, InstanceKind, Port, SignalKind};

/// The bits an expression needs; those of a constant depend on its value.
enum Need {
    Const,
    Bits(Option<u32>),
}

/// What a name or hierarchical reference denotes.
pub(crate) enum Res {
    Const,
    Type,
    Func,
    Signal {
        ty: Ty,
        dir: Option<(Direction, String)>,
        id: Option<SignalId>,
    },
    Instance(InstanceId, Option<String>),
    /// Here and below, with the instance whose module they were found in.
    InstArray(Vec<(Vec<i64>, InstanceId)>, Option<InstanceId>),
    Block(FrameId, Option<InstanceId>),
    Blocks(Vec<(i64, FrameId, String)>, Option<InstanceId>),
    Missing(String),
    /// Resolved to something whose members are not checked.
    Opaque,
}

/// A scope holding pattern variables.
fn push_names(env: &mut Env, names: Vec<(String, Ty)>) {
    let mut frame = Frame::default();
    for (n, ty) in names {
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

fn concat_parts(e: &Expr) -> Vec<&Expr> {
    match &e.kind {
        ExprKind::Concat(parts) => parts.iter().flat_map(concat_parts).collect(),
        _ => vec![e],
    }
}

fn res_of(sym: Sym) -> Res {
    match sym {
        Sym::Const { .. } => Res::Const,
        Sym::Type(_) => Res::Type,
        Sym::Func { .. } | Sym::Task { .. } => Res::Func,
        Sym::Signal { ty, id } => Res::Signal { ty, dir: None, id },
        Sym::Instance(id) => Res::Instance(id, None),
        Sym::InstArray(v) => Res::InstArray(v, None),
        Sym::IfacePort {
            iface: Some(id),
            modport,
        } => Res::Instance(id, modport),
        Sym::GenBlock(frame) => Res::Block(frame, None),
        Sym::GenArray(v) => Res::Blocks(v, None),
        Sym::IfacePort { iface: None, .. } | Sym::Modport => Res::Opaque,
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
    pub(crate) fn resolve(&mut self, env: &Env, e: &SyntaxNode) -> Option<Res> {
        match e.kind() {
            SyntaxKind::NameExpr => {
                let mut segs = ast::segments(e);
                match (segs.next(), segs.next(), segs.next()) {
                    (Some(n), None, _) => match self.lookup(env, n) {
                        Some(s) => Some(res_of(s)),
                        None => {
                            // LRM 23.8: the first name of a hierarchical name.
                            let dotted = e.parent().is_some_and(|p| {
                                matches!(p.kind(), SyntaxKind::MemberExpr | SyntaxKind::SelectExpr)
                                    && p.children().next().as_ref() == Some(e)
                            });
                            self.upward(n, dotted)
                        }
                    },
                    (Some(pkg), Some(n), None) => {
                        if self.package_frame(pkg).is_none() {
                            return Some(Res::Opaque);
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
                let base = ast::exprs(e).into_iter().next()?;
                let name = ast::name_of(e)?;
                let b = self.resolve(env, &base)?;
                Some(self.member(b, &name))
            }
            SyntaxKind::SelectExpr => {
                let sub = ast::exprs(e);
                let base = self.resolve(env, sub.first()?)?;
                let part = ast::has_token(e, SyntaxKind::Colon)
                    || ast::has_token(e, SyntaxKind::PlusColon)
                    || ast::has_token(e, SyntaxKind::MinusColon);
                let index = |me: &mut Self| sub.get(1).and_then(|x| me.eval_self(env, x).as_i64());
                Some(match base {
                    Res::InstArray(v, via) if !part => {
                        let Some(i) = index(self) else {
                            return Some(Res::Opaque);
                        };
                        let rest: Vec<(Vec<i64>, InstanceId)> = v
                            .into_iter()
                            .filter(|(k, _)| k.first() == Some(&i))
                            .map(|(k, id)| (k[1..].to_vec(), id))
                            .collect();
                        match rest.as_slice() {
                            [] => Res::Opaque,
                            [(k, id)] if k.is_empty() => {
                                self.seen_through(via, Res::Instance(*id, None))
                            }
                            _ => Res::InstArray(rest, via),
                        }
                    }
                    Res::Blocks(v, via) if !part => {
                        match index(self).and_then(|i| v.iter().find(|(k, _, _)| *k == i)) {
                            Some((_, f, _)) => Res::Block(*f, via),
                            None => Res::Opaque,
                        }
                    }
                    Res::Signal { ty, dir, id } => {
                        let ty = if part {
                            Ty::logic(self.shape(env, e).width, false)
                        } else {
                            select_elem(&ty)
                        };
                        Res::Signal { ty, dir, id }
                    }
                    other => other,
                })
            }
            SyntaxKind::ParenExpr => {
                let inner = ast::exprs(e).into_iter().next()?;
                self.resolve(env, &inner)
            }
            _ => Some(Res::Opaque),
        }
    }

    /// An instance above the current one named `n`, by instance or
    /// definition name (LRM 23.8).
    fn upward(&mut self, n: &str, dotted: bool) -> Option<Res> {
        if !self.expands() && !self.finalizing {
            if let Some(id) = self.upward_module(n) {
                return Some(Res::Instance(id, None));
            }
            if dotted {
                if let Some(id) = self.instance_above(n) {
                    return Some(Res::Instance(id, None));
                }
                self.later = true;
            }
            return None;
        }
        for k in (0..self.stack.len()).rev() {
            let id = self.stack[k].id;
            let inst = &self.instances[id];
            if inst.definition == n {
                self.unique_below(k + 1);
                return Some(Res::Instance(id, None));
            }
            if inst.name == n {
                self.unique_below(k);
                return Some(Res::Instance(id, None));
            }
            // LRM 23.8: an instance declared in a scope above.
            let child = self
                .inst_frame(id)
                .and_then(|f| self.frames[f].names.get(n).cloned())
                .filter(|s| dotted && matches!(s, Sym::Instance(_) | Sym::InstArray(_)));
            if let Some(s) = child {
                self.unique_below(k);
                return Some(res_of(s));
            }
        }
        self.not_above(n);
        // A sibling or an instance further on may not be elaborated yet.
        if dotted {
            self.later = true;
        }
        None
    }

    fn member(&mut self, base: Res, name: &str) -> Res {
        match base {
            Res::Instance(id, mp) => {
                let def = self.instances[id].definition.clone();
                let mut dir = None;
                if let Some(mp) = &mp {
                    let d = self.instances[id]
                        .modports
                        .iter()
                        .find(|m| m.name == *mp)
                        .and_then(|m| m.members.iter().find(|(n, _)| n == name))
                        .map(|(_, d)| *d);
                    match d {
                        Some(d) => dir = Some((d, mp.clone())),
                        None => {
                            return Res::Missing(format!(
                                "'{name}' is not in modport '{mp}' of '{def}'"
                            ))
                        }
                    }
                }
                let sym = self
                    .inst_frame(id)
                    .and_then(|f| self.frames[f].names.get(name).cloned());
                let via = self.instances[id].module.map(|_| id);
                match sym {
                    Some(Sym::Signal { ty, id }) => {
                        self.seen_through(via, Res::Signal { ty, dir, id })
                    }
                    Some(Sym::Modport) => Res::Instance(id, Some(name.to_string())),
                    Some(s) => self.seen_through(via, res_of(s)),
                    None if self.is_unknown_module(id) => Res::Opaque,
                    None => {
                        if self.stack.iter().any(|st| st.id == id) || self.is_open(id) {
                            self.later = true;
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
            Res::Block(f, via) => match self.frames[f].names.get(name).cloned() {
                Some(s) => self.seen_through(via, res_of(s)),
                None => Res::Missing(format!("'{name}' is not declared in the generate block")),
            },
            Res::Signal { ty, dir, id } => match ty.members.iter().find(|m| m.name == name) {
                Some(m) => Res::Signal {
                    ty: m.ty.clone(),
                    dir,
                    id,
                },
                None => Res::Opaque,
            },
            Res::Missing(m) => Res::Missing(m),
            _ => Res::Opaque,
        }
    }

    pub(crate) fn check_item(&mut self, env: &Env, node: &SyntaxNode) {
        match node.kind() {
            SyntaxKind::ContinuousAssign => {
                for ai in ast::children(node, SyntaxKind::AssignItem) {
                    let ex = ast::exprs(&ai);
                    if let (Some(l), Some(r)) = (ex.first(), ex.get(1)) {
                        let span = self.lib.span(&ai);
                        self.check_assign(env, l, r, true, span);
                    }
                }
            }
            SyntaxKind::Declarator | SyntaxKind::AnsiPort => {
                let value = ast::exprs(node).into_iter().last();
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
            SyntaxKind::GateInstantiation | SyntaxKind::HierInstance => {
                for list in node
                    .descendants()
                    .filter(|n| n.kind() == SyntaxKind::ArgList)
                {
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
            if bits > lw {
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
        if ew > lw {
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
            SyntaxKind::NameExpr => matches!(
                self.lookup_expr(env, e),
                Some(Sym::Const { .. } | Sym::Type(_))
            ),
            SyntaxKind::MemberExpr => match ast::exprs(e).first() {
                Some(b) => self.is_const(env, b),
                None => false,
            },
            SyntaxKind::SystemCallExpr => {
                let name = ast::first_token(e)
                    .map(|t| t.text().to_string())
                    .unwrap_or_default();
                if matches!(
                    name.as_str(),
                    "$bits"
                        | "$size"
                        | "$high"
                        | "$low"
                        | "$left"
                        | "$right"
                        | "$increment"
                        | "$dimensions"
                ) {
                    return true;
                }
                if !matches!(
                    name.as_str(),
                    "$clog2" | "$signed" | "$unsigned" | "$countones" | "$rtoi" | "$itor"
                ) {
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
            _ => ast::exprs(e).iter().all(|c| self.is_const(env, c)),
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
        let sub = ast::exprs(e);
        let (operands, rest): (&[SyntaxNode], &[SyntaxNode]) =
            match (e.kind(), ast::operator(e), sub.as_slice()) {
                (ParenExpr, _, [_]) | (UnaryExpr, Some(Plus | Minus | Tilde), [_]) => (&sub, &[]),
                (BinaryExpr, Some(op), [_, _]) if !is_relation(op) => match op {
                    Shl | Shr | AShl | AShr | StarStar => sub.split_at(1),
                    _ => (&sub, &[]),
                },
                (ConditionalExpr, _, [_, _, _]) => {
                    let (cond, values) = sub.split_at(1);
                    (values, cond)
                }
                (kind, _, _) => {
                    if small && self.is_const(env, e) {
                        return Need::Const;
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
        let mut most = Some(0);
        for (x, need) in operands.iter().zip(needs) {
            most = most
                .zip(self.bits(env, x, need))
                .map(|(a, b): (u32, u32)| a.max(b));
        }
        Need::Bits(most)
    }

    fn root_name(e: &SyntaxNode) -> Option<SyntaxNode> {
        let mut cur = e.clone();
        loop {
            if cur.kind() == SyntaxKind::NameExpr {
                return Some(cur);
            }
            cur = ast::exprs(&cur).into_iter().next()?;
        }
    }

    fn undeclared(&mut self, e: &SyntaxNode) {
        let Some(root) = Self::root_name(e) else {
            return;
        };
        let segs = ast::path_segments(&root);
        let [name] = segs.as_slice() else { return };
        let span = self.lib.span(&root);
        self.diag(
            Code::Undeclared,
            span,
            format!("undeclared identifier '{name}'"),
        );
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
            let Some(x) = ast::exprs(a).into_iter().next() else {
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
                let same =
                    pty.is_enum() && pty.enum_origin == lty.enum_origin && same_values(pty, &lty);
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
        let same = |t: &Ty| t.is_enum() && t.enum_origin == ty.enum_origin && same_values(t, ty);
        match r.kind() {
            ParenExpr => self.enum_value(env, ast::exprs(r).first()?, ty),
            ConditionalExpr => {
                let sub = ast::exprs(r);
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
        let binds = x
            .descendants_with_tokens()
            .any(|e| matches!(e.kind(), SyntaxKind::WithClause | SyntaxKind::KwMatches));
        if binds {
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
            // The key of a pattern item names a member, not a value.
            let key = n.parent().is_some_and(|p| {
                p.kind() == SyntaxKind::PatternItem
                    && ast::has_token(&p, SyntaxKind::Colon)
                    && ast::exprs(&p).last() != Some(&n)
            });
            if key
                || first_of(SyntaxKind::CallExpr)
                || first_of(SyntaxKind::MemberExpr)
                || crate::scope::item_use(env, &n).is_some()
            {
                continue;
            }
            let segs = ast::path_segments(&n);
            let [name] = segs.as_slice() else { continue };
            let Some(span) = self.lib.span(&n) else {
                continue;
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
                        let message = format!("undeclared identifier '{name}'");
                        self.diag(Code::Undeclared, Some(span), message);
                    }
                }
            }
        }
    }

    /// Whether `name` is a class, a covergroup or a forward typedef
    /// somewhere in the sources.
    fn is_opaque(&mut self, name: &str) -> bool {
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
                                classes.insert(t.text().to_string());
                                pending = false;
                            }
                            SyntaxKind::KwAutomatic | SyntaxKind::KwStatic => {}
                            _ => pending = false,
                        }
                    }
                    if matches!(k, SyntaxKind::KwClass | SyntaxKind::KwCovergroup) {
                        pending = true;
                    }
                }
            }
            (classes, forwards)
        })
    }

    /// LRM 6.18: a type name is declared before it is used.
    pub(crate) fn unknown_type(&mut self, tn: &SyntaxNode, name: &str) {
        // LRM 15.3, 15.4, 9.7: classes of the built-in std package.
        let std = matches!(name, "mailbox" | "semaphore" | "process");
        if std || self.lib.find(name).is_some() || self.is_opaque(name) {
            return;
        }
        if let Some(span) = self.lib.span(tn).filter(|s| self.const_seen.insert(*s)) {
            self.diag(
                Code::UnknownType,
                Some(span),
                format!("unknown type '{name}'"),
            );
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
        let Some(w) = ast::exprs(e).into_iter().nth(2) else {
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

    /// Bits of a streaming concatenation whose operands are all integral.
    fn stream_width(&mut self, env: &Env, e: &SyntaxNode) -> Option<u32> {
        let start = e
            .children_with_tokens()
            .filter(|t| t.kind() == SyntaxKind::LBrace)
            .last()?
            .text_range()
            .start();
        let mut total = 0u32;
        for x in e.children().filter(|c| c.text_range().start() > start) {
            if !ast::is_expr(x.kind()) || x.kind() == SyntaxKind::StreamingExpr {
                return None;
            }
            let integral = self
                .expr_ty(env, &x)
                .is_none_or(|t| t.is_integral() && t.unpacked.is_empty());
            if !integral {
                return None;
            }
            total = total.saturating_add(self.shape(env, &x).width);
        }
        Some(total)
    }

    /// LRM 11.4.14.3: a stream is not wider than the target it is assigned
    /// to. LRM 10.9.1: a positional pattern has one value per element or
    /// member.
    fn shape_check(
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
            SyntaxKind::AssignPatternExpr => {
                if r.children().any(|c| !ast::is_expr(c.kind())) {
                    return;
                }
                let given = r.children().count();
                let commas = ast::tokens(r)
                    .filter(|t| t.kind() == SyntaxKind::Comma)
                    .count();
                if given == 0 || given != commas + 1 {
                    return;
                }
                let (want, what) = match lty.unpacked.first() {
                    Some(d) => (d.0.abs_diff(d.1).saturating_add(1), "elements"),
                    None if lty.base == Base::Struct => (lty.members.len() as u64, "members"),
                    None => return,
                };
                if given as u64 != want {
                    let message =
                        format!("assignment pattern has {given} values for {want} {what}");
                    self.diag(Code::PatternCount, span, message);
                }
            }
            _ => {}
        }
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
            for conn in &child.connections {
                let out = child
                    .port(&conn.port)
                    .is_some_and(|p| matches!(p.direction, Direction::Out | Direction::InOut));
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

    /// LRM 28.10: a `pullup` or `pulldown` gives way to any other driver, so
    /// it is a constant only on a net that has none.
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
            for conn in &child.connections {
                let input = child
                    .port(&conn.port)
                    .is_some_and(|p| p.direction == Direction::In)
                    && child.kind != InstanceKind::Blackbox;
                if let Some(e) = conn.expr.as_ref().filter(|_| !input) {
                    add(usize::MAX, e);
                }
            }
        }
        let outside = |s: SignalId| {
            let name = inst.signals.get(s.index()).map(|x| &x.name);
            name.and_then(|n| inst.port(n))
                .is_some_and(|p| matches!(p.direction, Direction::In | Direction::InOut))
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
            if let Stmt::Assign { rhs, .. } = &mut p.body {
                let off = ExprKind::Const(LogicVec::fill(rhs.width, Bit::Z));
                rhs.kind = ExprKind::Opaque(vec![Expr {
                    kind: off,
                    ..rhs.clone()
                }]);
            }
            let message = "pull on a net with other drivers is not followed, \
                           what the net is without them is unknown";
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
            .filter(|n| n.kind() == SyntaxKind::ReturnStmt && !ast::exprs(n).is_empty())
            .collect();
        let name = ast::name_of(f).unwrap_or_default();
        for r in returns {
            let span = self.lib.span(&r);
            let message = format!("void function '{name}' returns a value");
            self.diag(Code::VoidReturn, span, message);
        }
    }

    fn missing(&mut self, e: &SyntaxNode, msg: String) {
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
            let sub = ast::exprs(e);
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
        match e.kind() {
            LiteralExpr => true,
            Error => false,
            NameExpr | MemberExpr | SelectExpr => {
                let mut ok = true;
                if e.kind() == SelectExpr {
                    for x in ast::exprs(e).iter().skip(1) {
                        ok &= self.rvalue(env, x);
                    }
                    self.select_width(env, e);
                }
                if let Some(base) = ast::exprs(e).into_iter().next() {
                    if e.kind() != NameExpr && crate::scope::item_use(env, &base).is_some() {
                        return ok;
                    }
                }
                match self.resolve(env, e) {
                    None => {
                        self.undeclared(e);
                        false
                    }
                    Some(Res::Missing(m)) => {
                        self.missing(e, m);
                        false
                    }
                    Some(Res::Signal { .. } | Res::Const | Res::Type) => ok,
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
                                self.diag(
                                    Code::Undeclared,
                                    span,
                                    format!("undeclared function '{name}'"),
                                );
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
            AssignPatternExpr => {
                for c in e.children() {
                    match c.kind() {
                        PatternItem => {
                            let ex = ast::exprs(&c);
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
                    for x in ast::exprs(e).iter().skip(1) {
                        ok &= self.rvalue(env, x);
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
                            _ => self.undeclared(e),
                        }
                        false
                    }
                    Some(Res::Missing(m)) => {
                        self.missing(e, m);
                        false
                    }
                    Some(Res::Signal { dir, .. }) => {
                        if let Some((Direction::In, mp)) = dir {
                            let member = ast::name_of(e)
                                .or_else(|| {
                                    Self::root_name(e).and_then(|r| ast::path_segments(&r).pop())
                                })
                                .unwrap_or_default();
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
            _ => self.rvalue(env, e),
        }
    }

    fn implicit_net(&mut self, env: &Env, name: &str, span: Option<verilox_span::Span>) {
        if self.stack.last().is_some_and(|s| s.nettype_none) {
            self.diag(
                Code::Undeclared,
                span,
                format!("undeclared identifier '{name}'"),
            );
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
    }

    /// A port connection expression: a simple undeclared name becomes an
    /// implicit net (LRM 6.10).
    fn connection_expr(&mut self, env: &Env, x: &SyntaxNode) -> bool {
        if x.kind() == SyntaxKind::NameExpr {
            let segs = ast::path_segments(x);
            if let [name] = segs.as_slice() {
                if self.resolve(env, x).is_none() {
                    let span = self.lib.span(x);
                    self.implicit_net(env, name, span);
                    return false;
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
        let ports = self.instances[child].ports.clone();
        let hspan = self.lib.span(hier);
        for p in &ports {
            if p.direction == Direction::Interface {
                if let Some(Conn { expr: Some(x), .. }) = conns.get(&p.name) {
                    if self.resolve(env, x).is_none() {
                        self.undeclared(x);
                    }
                }
                continue;
            }
            let unconnected = |me: &mut Self| {
                if p.direction == Direction::In {
                    me.diag(
                        Code::Unconnected,
                        hspan,
                        format!("input '{}' of '{inst}' is unconnected", p.name),
                    );
                }
            };
            match conns.get(&p.name) {
                None if self.instances[child].default_of(&p.name).is_some() => {}
                None => unconnected(self),
                Some(c) => match (&c.expr, c.implicit) {
                    (Some(x), _) => {
                        if self.connection_expr(env, x) {
                            if count == 1 {
                                self.enum_port(env, x, p, c.span);
                            }
                            self.port_width(env, x, p, count, inst, c.span);
                        }
                    }
                    (None, true) => match self.lookup(env, &p.name) {
                        Some(Sym::Signal { .. }) => {}
                        _ => self.diag(
                            Code::Undeclared,
                            c.span,
                            format!(
                                "no signal '{0}' for the implicit connection of port '{0}'",
                                p.name
                            ),
                        ),
                    },
                    (None, false) => unconnected(self),
                },
            }
        }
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
        let Some(pty) = &p.ty else { return };
        let et = self.expr_ty(env, x);
        let warn = |me: &mut Self, have: u64, want: u64| {
            me.diag(
                Code::PortWidth,
                span,
                format!(
                    "port '{}' of '{inst}' is {want} bits wide but is connected to {have} bits",
                    p.name
                ),
            );
        };
        if !pty.unpacked.is_empty() || et.as_ref().is_some_and(|t| !t.unpacked.is_empty()) {
            let Some(et) = et else { return };
            let total = |t: &Ty| {
                t.unpacked_sizes()
                    .iter()
                    .fold(u64::from(t.width()), |a, &n| a.saturating_mul(u64::from(n)))
            };
            if et.width() != pty.width() || total(&et) != total(pty) {
                warn(self, total(&et), total(pty));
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

    fn stmt(&mut self, env: &mut Env, s: &SyntaxNode) {
        use SyntaxKind::*;
        match s.kind() {
            SeqBlock | ParBlock => {
                env.locals.push(Frame::default());
                for c in s.children() {
                    match c.kind() {
                        DataDecl => self.local_decl(env, &c),
                        ParamDecl => self.local_param(env, &c),
                        TypedefDecl => self.local_typedef(env, &c),
                        Name | EndLabel | Attribute => {}
                        _ => self.stmt(env, &c),
                    }
                }
                env.locals.pop();
            }
            AssignStmt => {
                let ex = ast::exprs(s);
                let (Some(l), Some(r)) = (ex.first(), ex.last()) else {
                    return;
                };
                if ex.len() < 2 {
                    return;
                }
                let op = ast::tokens(s).map(|t| t.kind()).find(|k| is_assign_op(*k));
                let lok = self.lvalue(env, l, false);
                let rok = self.rvalue(env, r);
                if lok {
                    self.proc_net(env, l);
                    if let (Some(Eq | Le), Some(t)) = (op, self.expr_ty(env, l)) {
                        let span = self.lib.span(s);
                        self.shape_check(env, &t, r, span);
                    }
                }
                if lok && rok {
                    if let Some(lty) = self.expr_ty(env, l) {
                        let span = self.lib.span(s);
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
                let ex = ast::exprs(s);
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
                                        ty: Ty::int(),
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
                if ast::exprs(s)
                    .first()
                    .is_some_and(crate::pattern::has_matches) =>
            {
                let cond = ast::exprs(s).into_iter().next();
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
                let Some(sel) = ast::exprs(s).into_iter().next() else {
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
            IfStmt | CaseStmt | WhileStmt | DoWhileStmt | RepeatStmt | ForeverStmt | WaitStmt
            | LabeledStmt | ReturnStmt | CaseItem => {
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
                if let Some(t) = ast::exprs(x).first() {
                    if self.lvalue(env, t, false) {
                        self.proc_net(env, t);
                        self.enum_step(env, t, x);
                    }
                }
            }
            SyntaxKind::AssignExpr => {
                let ex = ast::exprs(x);
                let lok = ex.first().is_some_and(|l| self.lvalue(env, l, false));
                let mut rok = true;
                for r in ex.iter().skip(1) {
                    rok &= self.rvalue(env, r);
                }
                if let (true, Some(l), Some(r)) = (lok, ex.first(), ex.get(1)) {
                    self.proc_net(env, l);
                    if let (true, Some(lty)) = (rok, self.expr_ty(env, l)) {
                        let op = ast::tokens(x).map(|t| t.kind()).find(|k| is_assign_op(*k));
                        let span = self.lib.span(x);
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
        let ex = ast::exprs(c);
        if let Some(dt) = ast::child(c, SyntaxKind::DataType) {
            let ty = self.resolve_type(env, &dt);
            for x in &ex {
                self.rvalue(env, x);
            }
            if let (Some(n), Some(f)) = (ast::name_of(c), env.locals.last_mut()) {
                f.names.insert(n, Sym::Signal { ty, id: None });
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
        for d in ast::children(c, SyntaxKind::Declarator) {
            for x in ast::exprs(&d) {
                self.rvalue(env, &x);
            }
            let Some(n) = ast::name_of(&d) else { continue };
            let t = self.with_unpacked(env, &d, ty.clone());
            if let Some(r) = ast::exprs(&d).into_iter().last() {
                let span = self.lib.span(&d);
                self.shape_check(env, &t, &r, span);
            }
            if let Some(f) = env.locals.last_mut() {
                f.names.insert(n, Sym::Signal { ty: t, id: None });
            }
        }
    }

    pub(crate) fn local_param(&mut self, env: &mut Env, c: &SyntaxNode) {
        let declared = ast::child(c, SyntaxKind::DataType).map(|dt| self.resolve_type(env, &dt));
        for pa in ast::children(c, SyntaxKind::ParamAssign) {
            let Some(n) = ast::name_of(&pa) else { continue };
            let Some(x) = ast::exprs(&pa).into_iter().last() else {
                continue;
            };
            let (value, ty) = match &declared {
                Some(t) => (self.eval_to(env, &x, t), t.clone()),
                None => {
                    let (v, t) = self.eval_typed(env, &x);
                    crate::elab::packed_string(v, t)
                }
            };
            if let Some(f) = env.locals.last_mut() {
                f.names.insert(
                    n,
                    Sym::Const {
                        value,
                        ty: Rc::new(ty),
                    },
                );
            }
        }
    }

    pub(crate) fn local_typedef(&mut self, env: &mut Env, c: &SyntaxNode) {
        let (Some(n), Some(dt)) = (ast::name_of(c), ast::child(c, SyntaxKind::DataType)) else {
            return;
        };
        let ty = self.resolve_type(env, &dt);
        if let Some(f) = env.locals.last_mut() {
            f.names.insert(n, Sym::Type(ty));
        }
    }
}
