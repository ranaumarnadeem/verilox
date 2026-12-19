// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab::Elab;
use crate::ir::{Expr, ExprKind, SignalId, Stmt};
use crate::lower::{total_width, unset};
use crate::scope::{Env, Frame, FrameId, LetArg, Sym};
use crate::ty::{Ty, Value};
use crate::unroll::{changed, roots, set_flag};
use crate::Direction;

/// Most `let` arguments in scope at once; a `let` that uses itself stops here.
const MAX_LET_DEPTH: usize = 64;

/// Most calls inside calls that are expanded. Each takes some 50 KB of stack
/// in a debug build.
const CALL_DEPTH: usize = 16;

/// Most calls inside calls that are searched for effects.
const SEARCH_DEPTH: u32 = 64;

/// An argument of a function or task.
#[derive(Clone)]
pub(crate) struct Formal {
    pub name: String,
    pub ty: Ty,
    pub dir: Direction,
    /// Value when a call leaves the argument out.
    pub default: Option<SyntaxNode>,
}

/// A function or task with the frames of the scope that declares it.
#[derive(Clone)]
pub(crate) struct Callee {
    pub node: SyntaxNode,
    pub frames: Vec<FrameId>,
}

/// The expression a call gives an argument: one of the caller's, or a
/// default, which belongs to the scope of the declaration.
pub(crate) enum Actual {
    Given(SyntaxNode),
    Default(SyntaxNode),
}

/// What a function or task does besides giving a value.
#[derive(Default)]
pub(crate) struct Effects {
    /// Names from outside that it assigns, and that it uses.
    writes: BTreeSet<String>,
    uses: BTreeSet<String>,
    /// Whether it assigns to arguments of the call.
    outputs: bool,
    /// Whether it has delays or event controls, or calls too deep to follow.
    beyond_reach: bool,
    /// Syntax nodes of its body.
    size: usize,
}

/// Calls that become statements of the procedure around them.
#[derive(Default)]
pub(crate) struct Inlining {
    open: Vec<Open>,
    /// Subroutines with the prefix of their locals in this procedure.
    prefixes: Vec<(SyntaxNode, String)>,
    results: u32,
    /// What the calls in the expressions of the current statement do before
    /// it; `None` outside statements.
    before: Option<Vec<Stmt>>,
    /// Operands around the current one that may not be evaluated.
    pub optional: u32,
    /// Subroutines being searched for effects.
    searching: u32,
}

struct Open {
    node: SyntaxNode,
    /// Index in `Jumps` of the target that `return` ends.
    end: usize,
    result: Option<Expr>,
}

/// The state `Elab::statement_calls` sets aside.
pub(crate) struct Outer {
    before: Option<Vec<Stmt>>,
    optional: u32,
}

fn assign(lhs: Vec<Expr>, rhs: Expr, span: Span) -> Stmt {
    Stmt::Assign {
        lhs,
        rhs,
        blocking: true,
        span,
    }
}

/// The items of a subroutine without its header.
pub(crate) fn body_items(node: &SyntaxNode) -> Vec<SyntaxNode> {
    use SyntaxKind::*;
    node.children()
        .filter(|c| {
            !matches!(
                c.kind(),
                DataType | Name | TfPortList | PortDecl | EndLabel | Attribute
            )
        })
        .collect()
}

fn direction(node: &SyntaxNode) -> Option<Direction> {
    use SyntaxKind::*;
    ast::tokens(node).find_map(|t| match t.kind() {
        KwInput => Some(Direction::In),
        KwOutput => Some(Direction::Out),
        KwInout => Some(Direction::InOut),
        KwRef => Some(Direction::Ref),
        _ => None,
    })
}

impl Elab<'_> {
    pub(crate) fn callee(&mut self, env: &Env, call: &SyntaxNode) -> Option<Callee> {
        if let Some(sym) = self.member_subroutine(env, call) {
            return match sym {
                Sym::Func { node, frames } | Sym::Task { node, frames } => {
                    Some(Callee { node, frames })
                }
                _ => None,
            };
        }
        let name = match call.kind() {
            SyntaxKind::NameExpr => call.clone(),
            _ => ast::child(call, SyntaxKind::NameExpr)?,
        };
        match self.lookup_subroutine(env, &name)? {
            Sym::Func { node, frames } | Sym::Task { node, frames } => {
                Some(Callee { node, frames })
            }
            _ => None,
        }
    }

    /// The expression `e` stands for and where to read it, when `e` is a
    /// formal of the `let` being expanded or a use of a `let` (LRM 11.12).
    pub(crate) fn let_expansion(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
    ) -> Option<(SyntaxNode, Env, Option<Ty>)> {
        if !self.has_lets {
            return None;
        }
        let callee = match e.kind() {
            SyntaxKind::NameExpr => {
                if let [name] = ast::path_segments(e).as_slice() {
                    if let Some(a) = env.lets.iter().rev().find(|a| &a.name == name) {
                        return Some((a.actual.clone(), a.env.clone(), a.ty.clone()));
                    }
                }
                e.clone()
            }
            SyntaxKind::CallExpr => ast::child(e, SyntaxKind::NameExpr)?,
            _ => return None,
        };
        let Some(Sym::Func { node, frames }) = self.lookup_subroutine(env, &callee) else {
            return None;
        };
        if node.kind() != SyntaxKind::LetDecl || env.lets.len() > MAX_LET_DEPTH {
            return None;
        }
        let call = (e.kind() == SyntaxKind::CallExpr).then_some(e);
        let (body, at) = self.bind_let(env, &node, frames, call)?;
        Some((body, at, None))
    }

    fn bind_let(
        &mut self,
        env: &Env,
        decl: &SyntaxNode,
        frames: Vec<FrameId>,
        call: Option<&SyntaxNode>,
    ) -> Option<(SyntaxNode, Env)> {
        let body = ast::exprs(decl).into_iter().last()?;
        let decl_env = Env {
            frames: frames.clone(),
            ..Env::default()
        };
        let mut ordered = Vec::new();
        let mut named = HashMap::new();
        if let Some(list) = call.and_then(|c| ast::child(c, SyntaxKind::ArgList)) {
            for a in list.children() {
                let value = ast::exprs(&a).into_iter().next();
                match (a.kind(), value) {
                    (SyntaxKind::NamedArg, Some(v)) => {
                        if let Some(n) = ast::name_of(&a) {
                            named.insert(n, v);
                        }
                    }
                    (SyntaxKind::OrderedArg, v) => ordered.push(v),
                    _ => {}
                }
            }
        }
        let mut lets = Vec::new();
        let ports = ast::child(decl, SyntaxKind::LetPortList);
        for (k, port) in ports
            .iter()
            .flat_map(|l| ast::children(l, SyntaxKind::LetPort))
            .enumerate()
        {
            let name = ast::name_of(&port)?;
            let ty = ast::child(&port, SyntaxKind::DataType)
                .map(|dt| self.resolve_type(&decl_env, &dt))
                .filter(|t| t.is_integral() && t.unpacked.is_empty());
            let given = named
                .remove(&name)
                .or_else(|| ordered.get(k).cloned().flatten());
            let (actual, at) = match given {
                Some(x) => (x, env.clone()),
                None => (ast::exprs(&port).into_iter().next()?, decl_env.clone()),
            };
            lets.push(LetArg {
                name,
                actual,
                env: at,
                ty,
            });
        }
        let mut all = env.lets.as_ref().clone();
        all.extend(lets);
        Some((
            body,
            Env {
                frames,
                lets: Rc::new(all),
                ..Env::default()
            },
        ))
    }

    /// A function or task of an interface, called through an interface port
    /// or an interface instance: `b.mix(a)`.
    pub(crate) fn member_subroutine(&mut self, env: &Env, call: &SyntaxNode) -> Option<Sym> {
        let member = call
            .children()
            .next()
            .filter(|n| n.kind() == SyntaxKind::MemberExpr)?;
        let base = ast::exprs(&member).into_iter().next()?;
        let name = ast::name_of(&member)?;
        let Some(crate::check::Res::Instance(id, _)) = self.resolve(env, &base) else {
            return None;
        };
        let frame = self.inst_frame(id)?;
        match self.frames[frame].names.get(&name).cloned()? {
            s @ (Sym::Func { .. } | Sym::Task { .. }) => Some(s),
            _ => None,
        }
    }

    /// The arguments of a function or task declaration, from an ANSI argument
    /// list or from argument declarations in the body (LRM 13.3).
    pub(crate) fn formals(&mut self, def_env: &Env, node: &SyntaxNode) -> Vec<Formal> {
        use SyntaxKind::*;
        let mut formals: Vec<Formal> = Vec::new();
        if let Some(list) = ast::child(node, TfPortList) {
            let mut dir = Direction::In;
            let mut prev = Ty::logic(1, false);
            for port in ast::children(&list, TfPort) {
                let given = direction(&port);
                dir = given.unwrap_or(dir);
                if let Some(dt) = ast::child(&port, DataType) {
                    prev = self.resolve_type(def_env, &dt);
                } else if given.is_some() {
                    prev = Ty::logic(1, false);
                }
                if let Some(name) = ast::name_of(&port) {
                    formals.push(Formal {
                        name,
                        ty: self.with_unpacked(def_env, &port, prev.clone()),
                        dir,
                        default: ast::exprs(&port).into_iter().last(),
                    });
                }
            }
        }
        for decl in ast::children(node, PortDecl) {
            let declared = ast::child(&decl, DataType);
            let ty = declared.as_ref().map(|dt| self.resolve_type(def_env, dt));
            for d in ast::children(&decl, Declarator) {
                let Some(name) = ast::name_of(&d) else {
                    continue;
                };
                // `input x; integer x;`
                let again = ast::children(node, DataDecl).find(|c| {
                    ast::children(c, Declarator)
                        .any(|d| ast::name_of(&d).as_deref() == Some(name.as_str()))
                });
                let ty = match (&ty, again.and_then(|c| ast::child(&c, DataType))) {
                    (Some(ty), _) => ty.clone(),
                    (None, Some(dt)) => self.resolve_type(def_env, &dt),
                    (None, None) => Ty::logic(1, false),
                };
                formals.push(Formal {
                    name,
                    ty: self.with_unpacked(def_env, &d, ty),
                    dir: direction(&decl).unwrap_or(Direction::In),
                    default: None,
                });
            }
        }
        formals
    }

    /// What a call gives each argument, by position or by name (LRM 13.5.4).
    pub(crate) fn actuals(&self, formals: &[Formal], call: &SyntaxNode) -> Vec<Option<Actual>> {
        let args: Vec<SyntaxNode> = ast::child(call, SyntaxKind::ArgList)
            .map(|l| l.children().collect())
            .unwrap_or_default();
        let given = |(i, f): (usize, &Formal)| {
            let named = args.iter().find(|a| {
                a.kind() == SyntaxKind::NamedArg
                    && ast::name_of(a).as_deref() == Some(f.name.as_str())
            });
            let ordered = || args.get(i).filter(|a| a.kind() == SyntaxKind::OrderedArg);
            named
                .or_else(ordered)
                .and_then(|a| ast::exprs(a).into_iter().next())
                .map(Actual::Given)
                .or_else(|| f.default.clone().map(Actual::Default))
        };
        formals.iter().enumerate().map(given).collect()
    }

    pub(crate) fn effects_of(&mut self, callee: &Callee) -> Rc<Effects> {
        let key = (callee.node.clone(), callee.frames.clone());
        if let Some(e) = self.call_effects.get(&key) {
            return Rc::clone(e);
        }
        if self.inlining.searching >= SEARCH_DEPTH {
            return Rc::new(Effects {
                beyond_reach: true,
                ..Effects::default()
            });
        }
        // What a recursive call inside sees.
        self.call_effects.insert(key.clone(), Rc::default());
        self.inlining.searching += 1;
        let effects = Rc::new(self.find_effects(callee));
        self.inlining.searching -= 1;
        self.call_effects.insert(key, Rc::clone(&effects));
        effects
    }

    fn find_effects(&mut self, callee: &Callee) -> Effects {
        use SyntaxKind::*;
        let def_env = Env {
            frames: callee.frames.clone(),
            ..Env::default()
        };
        let formals = self.formals(&def_env, &callee.node);
        let mut own: BTreeSet<String> = formals.iter().map(|f| f.name.clone()).collect();
        own.extend(ast::name_of(&callee.node));
        let mut out = Effects {
            outputs: formals.iter().any(|f| f.dir != Direction::In),
            ..Effects::default()
        };
        let mut called = Vec::new();
        for item in body_items(&callee.node) {
            out.writes.extend(changed(&item));
            for n in item.descendants() {
                out.size += 1;
                match n.kind() {
                    TimingStmt | WaitStmt => out.beyond_reach = true,
                    Declarator => own.extend(ast::name_of(&n)),
                    ForInit if ast::child(&n, DataType).is_some() => own.extend(ast::name_of(&n)),
                    ForeachVars => {
                        own.extend(n.children().skip(1).filter_map(|v| ast::name_text(&v)))
                    }
                    NameExpr => {
                        out.uses.extend(roots(&n));
                        if n.parent().is_some_and(|p| p.kind() == ExprStmt) {
                            called.push(n);
                        }
                    }
                    CallExpr => called.push(n),
                    _ => {}
                }
            }
        }
        for call in &called {
            out.writes.extend(self.assigned_by_call(&def_env, call).0);
        }
        out.writes.retain(|n| !own.contains(n));
        out.uses.retain(|n| !own.contains(n));
        // The names the subroutines it calls use are outside names there, also
        // where a local here has the same name.
        for call in &called {
            let Some(callee) = self.callee(&def_env, call) else {
                continue;
            };
            let e = self.effects_of(&callee);
            out.writes.extend(e.writes.iter().cloned());
            out.uses.extend(e.uses.iter().cloned());
            out.beyond_reach |= e.beyond_reach;
        }
        out
    }

    /// The variables of the caller that a call assigns through its arguments,
    /// and those it assigns by name.
    fn assigned_by_call(
        &mut self,
        env: &Env,
        call: &SyntaxNode,
    ) -> (BTreeSet<String>, BTreeSet<String>) {
        let Some(callee) = self.callee(env, call) else {
            return Default::default();
        };
        let effects = self.effects_of(&callee);
        let mut through = BTreeSet::new();
        if effects.outputs {
            let def_env = Env {
                frames: callee.frames.clone(),
                ..Env::default()
            };
            let formals = self.formals(&def_env, &callee.node);
            for (f, a) in formals.iter().zip(self.actuals(&formals, call)) {
                if let (true, Some(Actual::Given(x))) = (f.dir != Direction::In, a) {
                    through.extend(roots(&x));
                }
            }
        }
        (through, effects.writes.clone())
    }

    /// The variables that `s` and the statements in it assign or declare,
    /// also through calls.
    pub(crate) fn all_changed(&mut self, env: &Env, s: &SyntaxNode) -> BTreeSet<String> {
        let mut out = changed(s);
        for call in calls_in(s) {
            let (through, by_name) = self.assigned_by_call(env, &call);
            out.extend(through);
            out.extend(by_name);
        }
        out
    }

    /// Whether a call in the procedure around `s` uses the variable `name`
    /// of the module.
    pub(crate) fn used_by_calls(&mut self, env: &Env, s: &SyntaxNode, name: &str) -> bool {
        use SyntaxKind::*;
        let procedure = s.ancestors().find(|n| {
            matches!(
                n.kind(),
                AlwaysConstruct | InitialConstruct | FinalConstruct | FunctionDecl | TaskDecl
            )
        });
        let calls = procedure.iter().flat_map(calls_in).collect::<Vec<_>>();
        calls.iter().any(|c| {
            self.callee(env, c)
                .is_some_and(|c| self.effects_of(&c).uses.contains(name))
        })
    }

    /// Whether a call does more than give a value.
    pub(crate) fn has_effects(&mut self, callee: &Callee) -> bool {
        let e = self.effects_of(callee);
        e.outputs || !e.writes.is_empty()
    }

    /// Whether the value of a call depends only on its arguments.
    pub(crate) fn is_closed(&mut self, callee: &Callee) -> bool {
        let e = self.effects_of(callee);
        !e.outputs
            && e.writes.is_empty()
            && !e.uses.iter().any(|n| {
                matches!(
                    self.lookup_frames(&callee.frames, n),
                    Some(Sym::Signal { id: Some(_), .. })
                )
            })
    }

    /// Starts a statement: what the calls in its expressions do is collected
    /// until `end_statement`.
    pub(crate) fn start_statement(&mut self) -> Outer {
        Outer {
            before: self.inlining.before.replace(Vec::new()),
            optional: std::mem::take(&mut self.inlining.optional),
        }
    }

    /// What the calls in the statement do before it.
    pub(crate) fn end_statement(&mut self, outer: Outer) -> Vec<Stmt> {
        self.inlining.optional = outer.optional;
        std::mem::replace(&mut self.inlining.before, outer.before).unwrap_or_default()
    }

    /// A function or task called as a statement.
    pub(crate) fn lower_call_stmt(&mut self, env: &Env, call: &SyntaxNode, span: Span) -> Stmt {
        if let Some(callee) = self.callee(env, call) {
            if let Some((stmts, _)) = self.expand(env, call, &callee, span) {
                return Stmt::Block(stmts);
            }
            if let Some(s) = self.recursive_task_call(env, call, &callee, span) {
                return s;
            }
        }
        let name = match call.kind() {
            SyntaxKind::CallExpr => call.children().next(),
            _ => Some(call.clone()),
        };
        let args = self.sys_args(call);
        let args = args.iter().map(|x| self.lower_expr(env, x, span)).collect();
        Stmt::Call(name.map(|n| ast::text(&n)).unwrap_or_default(), args)
    }

    /// A task that calls itself, kept with its body in the instance's
    /// functions and called with an argument for each formal.
    fn recursive_task_call(
        &mut self,
        env: &Env,
        call: &SyntaxNode,
        callee: &Callee,
        span: Span,
    ) -> Option<Stmt> {
        let node = &callee.node;
        let recursive = self.inlining.open.iter().any(|o| o.node == *node);
        if node.kind() != SyntaxKind::TaskDecl || !recursive || self.effects_of(callee).beyond_reach
        {
            return None;
        }
        let def_env = Env {
            frames: callee.frames.clone(),
            ..Env::default()
        };
        let formals = self.formals(&def_env, node);
        let actuals = self.actuals(&formals, call);
        let mut args = Vec::new();
        for (f, a) in formals.iter().zip(&actuals) {
            let (env, x) = match a {
                Some(Actual::Given(x)) => (env, x),
                Some(Actual::Default(x)) if f.dir == Direction::In => (&def_env, x),
                _ => return None,
            };
            args.push(match f.dir {
                Direction::In => self.lower_to(env, x, &f.ty, span),
                Direction::Out | Direction::InOut => {
                    let mut targets = self.output(env, x, span);
                    if targets.len() != 1 {
                        return None;
                    }
                    targets.pop()?
                }
                _ => return None,
            });
        }
        let name = ast::name_of(node)?;
        let cur = self.current()?;
        let key = self.lowered_function(node, callee.frames.clone(), Vec::new(), &name, cur)?;
        Some(Stmt::Call(key, args))
    }

    /// A call in an expression of a function that also assigns: its body runs
    /// before the statement. Where the call may not happen at all, what it
    /// assigns becomes unknown.
    pub(crate) fn lower_call_with_effects(
        &mut self,
        env: &Env,
        call: &SyntaxNode,
        callee: &Callee,
        span: Span,
    ) -> Expr {
        let ret = self.function_return_ty(&callee.frames, &callee.node);
        let value = |kind| Expr {
            kind,
            width: total_width(&ret).max(1),
            signed: ret.signed,
            span,
        };
        if self.inlining.optional == 0 && self.inlining.before.is_some() {
            if let Some((mut stmts, Some(result))) = self.expand(env, call, callee, span) {
                self.inlining.results += 1;
                let name = ast::name_of(&callee.node).unwrap_or_default();
                let own = format!("{name}()#{}", self.inlining.results);
                stmts.push(assign(
                    vec![value(ExprKind::Local(own.clone()))],
                    result,
                    span,
                ));
                self.inlining.before.get_or_insert_default().extend(stmts);
                return value(ExprKind::Local(own));
            }
        }
        let args = self.sys_args(call);
        let args: Vec<Expr> = args.iter().map(|x| self.lower_expr(env, x, span)).collect();
        for place in self.places_of_call(env, call, callee, span) {
            let unknown = Expr {
                kind: ExprKind::Opaque([&args[..], std::slice::from_ref(&place)].concat()),
                width: place.width,
                signed: false,
                span,
            };
            if let Some(before) = &mut self.inlining.before {
                before.push(assign(vec![place], unknown, span));
            }
        }
        value(ExprKind::Opaque(args))
    }

    fn places_of_call(
        &mut self,
        env: &Env,
        call: &SyntaxNode,
        callee: &Callee,
        span: Span,
    ) -> Vec<Expr> {
        let def_env = Env {
            frames: callee.frames.clone(),
            ..Env::default()
        };
        let formals = self.formals(&def_env, &callee.node);
        let mut out = Vec::new();
        for (f, a) in formals.iter().zip(self.actuals(&formals, call)) {
            if let (true, Some(Actual::Given(x))) = (f.dir != Direction::In, a) {
                out.extend(self.output(env, &x, span));
            }
        }
        for name in &self.effects_of(callee).writes {
            self.lose(env, name);
            if let Some(Sym::Signal { ty, id: Some(id) }) = self.lookup_frames(&callee.frames, name)
            {
                out.push(signal(id, &ty, span));
            }
        }
        out
    }

    /// The targets of an output argument.
    fn output(&mut self, env: &Env, x: &SyntaxNode, span: Span) -> Vec<Expr> {
        for name in roots(x) {
            self.lose(env, &name);
        }
        self.lower_lhs(env, x, span)
    }

    /// The prefix of the locals of `node`: its name, numbered when another
    /// subroutine of that name is expanded in the same procedure. A static
    /// variable is the same one in every call (LRM 13.3.1).
    fn prefix_of(&mut self, node: &SyntaxNode) -> String {
        if let Some((_, p)) = self.inlining.prefixes.iter().find(|(n, _)| n == node) {
            return p.clone();
        }
        let name = ast::name_of(node).unwrap_or_default();
        let mut prefix = format!("{name}.");
        let mut n = 1;
        while self.inlining.prefixes.iter().any(|(_, p)| *p == prefix) {
            n += 1;
            prefix = format!("{name}#{n}.");
        }
        self.inlining.prefixes.push((node.clone(), prefix.clone()));
        prefix
    }

    /// The statements a call stands for, and the local with the result:
    /// arguments are copied in, the body runs, outputs are copied out
    /// (LRM 13.5). `None` for a recursive call and for a body with delays.
    fn expand(
        &mut self,
        env: &Env,
        call: &SyntaxNode,
        callee: &Callee,
        span: Span,
    ) -> Option<(Vec<Stmt>, Option<Expr>)> {
        let effects = self.effects_of(callee);
        let node = &callee.node;
        let open = &self.inlining.open;
        if effects.beyond_reach || open.len() >= CALL_DEPTH || open.iter().any(|o| o.node == *node)
        {
            return None;
        }
        if let Some(left) = self.unroll_left.as_mut() {
            *left = left.checked_sub(effects.size)?;
        }
        let def_env = Env {
            frames: callee.frames.clone(),
            ..Env::default()
        };
        let formals = self.formals(&def_env, node);
        let actuals = self.actuals(&formals, call);
        let again = self.inlining.prefixes.iter().any(|(n, _)| n == node);
        let prefix = self.prefix_of(node);
        let local = |name: &str, ty: &Ty| Expr {
            kind: ExprKind::Local(format!("{prefix}{name}")),
            width: total_width(ty).max(1),
            signed: ty.signed && ty.unpacked.is_empty(),
            span,
        };
        let assigned = self.all_changed(&def_env, node);
        let mut frame = Frame::default();
        let mut out = Vec::new();
        for (f, a) in formals.iter().zip(&actuals) {
            let mut sym = Sym::Signal {
                ty: f.ty.clone(),
                id: None,
            };
            let source = match a {
                Some(Actual::Given(x)) => Some((env, x)),
                Some(Actual::Default(x)) => Some((&def_env, x)),
                None => None,
            };
            if again && f.dir == Direction::Out {
                // Not what the call before this one left.
                out.push(assign(
                    vec![local(&f.name, &f.ty)],
                    unset(&f.ty, span),
                    span,
                ));
            }
            if let (Some((env, x)), true) = (source, f.dir != Direction::Out) {
                let fixed = f.dir == Direction::In && !assigned.contains(&f.name);
                if fixed && self.is_const(env, x) {
                    let value = self.eval_to(env, x, &f.ty);
                    if let Value::Logic(_) | Value::Array(_) = value {
                        let ty = Rc::new(f.ty.clone());
                        sym = Sym::Const { value, ty };
                    }
                }
                if matches!(sym, Sym::Signal { .. }) {
                    let value = self.lower_to(env, x, &f.ty, span);
                    out.push(assign(vec![local(&f.name, &f.ty)], value, span));
                }
            }
            frame.names.insert(f.name.clone(), sym);
        }
        let mut result = None;
        let mut ret = None;
        if let (SyntaxKind::FunctionDecl, Some(name)) = (node.kind(), ast::name_of(node)) {
            let ty = self.function_return_ty(&callee.frames, node);
            if ty.width() > 0 {
                let place = local(&name, &ty);
                out.push(assign(vec![place.clone()], unset(&ty, span), span));
                result = Some(place);
            }
            ret = Some(ty.clone());
            frame.names.insert(name, Sym::Signal { ty, id: None });
        }
        // Frames of loops are found by their depth.
        let mut locals = vec![Frame::default(); env.locals.len()];
        locals.push(frame);
        let mut inner = Env {
            locals,
            prefix: prefix.clone(),
            ..def_env
        };
        for name in &effects.writes {
            self.lose(env, name);
        }
        let saved_unit = std::mem::replace(&mut self.cur_unit, self.lib.unit_of(node));
        let saved_ret = std::mem::replace(&mut self.fn_result, ret);
        let end = self.enter_jump(ast::name_of(node).or(Some(String::new())));
        self.inlining.open.push(Open {
            node: node.clone(),
            end,
            result: result.clone(),
        });
        let items = body_items(node);
        for d in items.iter().filter(|d| again && is_plain_variable(d)) {
            self.local_decl(&mut inner, d);
            for name in ast::children(d, SyntaxKind::Declarator).filter_map(|d| ast::name_of(&d)) {
                if let Some(Sym::Signal { ty, .. }) = self.lookup(&inner, &name) {
                    let place = local(&name, &ty);
                    out.push(assign(vec![place], unset(&ty, span), span));
                }
            }
        }
        let mut body = self.block_items(&mut inner, &items, span);
        self.inlining.open.pop();
        if let Some(stop) = self.leave_jump() {
            body.insert(0, set_flag(&stop, false, span));
        }
        self.fn_result = saved_ret;
        self.cur_unit = saved_unit;
        out.append(&mut body);
        for (f, a) in formals.iter().zip(&actuals) {
            if let (true, Some(Actual::Given(x))) = (f.dir != Direction::In, a) {
                let lhs = self.output(env, x, span);
                out.push(assign(lhs, local(&f.name, &f.ty), span));
            }
        }
        Some((out, result))
    }

    /// A `return` in an expanded body; `None` elsewhere.
    pub(crate) fn lower_return(&mut self, value: Option<Expr>, span: Span) -> Option<Stmt> {
        let open = self.inlining.open.last()?;
        let (end, result) = (open.end, open.result.clone());
        let mut out = Vec::new();
        if let (Some(place), Some(value)) = (result, value) {
            out.push(assign(vec![place], value, span));
        }
        out.push(self.stop(end, span));
        Some(Stmt::Block(out))
    }
}

/// Whether a declaration makes variables that are new in every call and have
/// no value yet.
fn is_plain_variable(decl: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    decl.kind() == DataDecl
        && !ast::has_token(decl, KwStatic)
        && ast::children(decl, Declarator).all(|d| ast::exprs(&d).is_empty())
}

/// The calls in `s`, also of tasks without an argument list.
fn calls_in(s: &SyntaxNode) -> Vec<SyntaxNode> {
    use SyntaxKind::*;
    s.descendants()
        .filter(|n| match n.kind() {
            CallExpr => true,
            NameExpr => n.parent().is_some_and(|p| p.kind() == ExprStmt),
            _ => false,
        })
        .collect()
}

fn signal(id: SignalId, ty: &Ty, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Signal { signal: id, lsb: 0 },
        width: total_width(ty).max(1),
        signed: ty.signed,
        span,
    }
}

pub(crate) type EffectsCache = HashMap<(SyntaxNode, Vec<FrameId>), Rc<Effects>>;
