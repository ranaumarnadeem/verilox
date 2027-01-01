// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use verilox_const::LogicVec;
use verilox_diag::Code;
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::check::Res;
use crate::elab::Elab;
use crate::eval::is_prefix;
use crate::ir::{Expr, ExprKind, Qualifier, SignalId, Stmt};
use crate::lower::{starting, stepped, total_width, unset};
use crate::scope::{Env, Frame, FrameId, LetArg, Sym};
use crate::ty::{types_match, Ty, Value};
use crate::unroll::{changed, declared, is_inner, not, roots, set_flag};
use crate::Direction;

/// Most `let` declarations expanded inside each other.
const MAX_LET_DEPTH: usize = 64;

/// Most expansions of `let` declarations, and of default arguments inside
/// each other, for one item.
const MAX_EXPANSIONS: usize = 1 << 18;

/// How deep headers of functions and tasks are read for each other, and how
/// many for one.
const MAX_HEADER_DEPTH: usize = 64;
const MAX_HEADERS: usize = 1 << 16;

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
    pub by_ref: bool,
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
/// default, read in the scope of the declaration.
pub(crate) enum Actual {
    Given(SyntaxNode),
    Default(SyntaxNode, Env),
}

/// The part of the header of a function or task that is being read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Header {
    Result,
    Arguments,
}

/// What a function or task does besides giving a value.
#[derive(Default)]
pub(crate) struct Effects {
    /// Names from outside that it assigns, and that it uses.
    writes: BTreeSet<String>,
    uses: BTreeSet<String>,
    /// The names it uses that start a hierarchical name.
    paths: BTreeSet<String>,
    /// Whether it assigns to arguments of the call.
    outputs: bool,
    /// Whether it has delays or event controls, or calls too deep to follow.
    beyond_reach: bool,
    /// Whether every call has variables of its own.
    automatic: bool,
    /// Syntax nodes of its body.
    size: usize,
}

/// Calls that become statements of the procedure around them.
#[derive(Default)]
pub(crate) struct Inlining {
    open: Vec<Open>,
    /// Whether a function is lowered on its own: every call of it has
    /// variables of its own.
    pub alone: bool,
    /// Subroutines with the prefix of their locals in this procedure.
    prefixes: Vec<(SyntaxNode, String)>,
    results: u32,
    /// What the calls and increments in the expressions of the current
    /// statement do before it; `None` outside statements.
    before: Option<Vec<Step>>,
    /// Whether the current expression is evaluated more than once.
    pub repeated: u32,
    /// Whether increments take effect where they are evaluated, not after
    /// the statement.
    pub at_once: u32,
    /// Subroutines being searched for effects.
    searching: u32,
}

/// A statement that a call or an increment in an expression stands for.
struct Step {
    stmt: Stmt,
    /// Whether it changes more than what only the expression uses.
    outside: bool,
}

struct Open {
    node: SyntaxNode,
    automatic: bool,
    /// Index in `Jumps` of the target that `return` ends.
    end: usize,
    result: Option<Expr>,
}

/// What a call stands for.
struct Called {
    /// Copies the arguments in and runs the body.
    body: Vec<Stmt>,
    /// Copies the outputs out.
    outputs: Vec<Stmt>,
    /// The local with the result.
    result: Option<Expr>,
}

/// The state `Elab::statement_calls` sets aside.
pub(crate) struct Outer {
    before: Option<Vec<Step>>,
    repeated: u32,
    at_once: u32,
}

fn assign(lhs: Vec<Expr>, rhs: Expr, span: Span) -> Stmt {
    Stmt::Assign {
        lhs,
        rhs,
        blocking: true,
        span,
    }
}

/// Whether `decl` in a subroutine only gives the type of its argument `name`,
/// as in `input x; integer x;`.
pub(crate) fn types_argument(decl: &SyntaxNode, name: &str) -> bool {
    use SyntaxKind::*;
    let body = decl.parent().filter(|p| is_subroutine(p.kind()));
    body.is_some_and(|f| {
        ast::children(&f, PortDecl)
            .flat_map(|p| ast::children(&p, Declarator).collect::<Vec<_>>())
            .any(|d| ast::name_of(&d).as_deref() == Some(name))
    })
}

fn is_subroutine(k: SyntaxKind) -> bool {
    matches!(k, SyntaxKind::FunctionDecl | SyntaxKind::TaskDecl)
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

/// LRM 13.5.2: a `const ref` argument is only read.
fn direction(node: &SyntaxNode) -> Option<Direction> {
    use SyntaxKind::*;
    if ast::has_token(node, KwConst) {
        return Some(Direction::In);
    }
    ast::token_kinds(node).find_map(|k| match k {
        KwInput => Some(Direction::In),
        KwOutput => Some(Direction::Out),
        KwInout => Some(Direction::InOut),
        KwRef => Some(Direction::Ref),
        _ => None,
    })
}

/// Whether an increment of `x` changes something. Each step lowers `x` more
/// than once, so steps of steps would double it every time.
fn may_be_target(x: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    match x.kind() {
        ParenExpr => ast::first_expr(x).is_some_and(|x| may_be_target(&x)),
        NameExpr | MemberExpr | SelectExpr | ConcatExpr => true,
        _ => false,
    }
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
    /// formal of the `let` being expanded, a use of a `let` (LRM 11.12) or a
    /// modport port with an expression.
    pub(crate) fn let_expansion(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
    ) -> Option<(SyntaxNode, Env, Option<Ty>)> {
        if !self.has_lets && !self.has_port_exprs {
            return None;
        }
        if let Some((x, at)) = self.port_expr(env, e) {
            use SyntaxKind::*;
            let own = matches!(
                x.kind(),
                NameExpr | MemberExpr | SelectExpr | ConcatExpr | ReplicationExpr | ParenExpr
            );
            let ty = (!own).then(|| self.shape(&at, &x));
            return Some((x, at, ty.map(|s| Ty::logic(s.width, s.signed))));
        }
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
        let Some(Sym::Func { node, frames }) = self.declared_subroutine(env, &callee) else {
            return None;
        };
        if node.kind() != SyntaxKind::LetDecl || !self.may_expand(env, &callee, &node) {
            return None;
        }
        let call = (e.kind() == SyntaxKind::CallExpr).then_some(e);
        let (body, at) = self.bind_let(env, &node, frames, call)?;
        Some((body, at, None))
    }

    /// LRM 11.12: a `let` does not use itself.
    fn may_expand(&mut self, env: &Env, name: &SyntaxNode, decl: &SyntaxNode) -> bool {
        let name = ast::text(name);
        if env.open.contains(decl) {
            self.once(
                Code::RecursiveDef,
                decl,
                format!("let '{name}' uses itself"),
            );
            return false;
        }
        if env.open.len() >= MAX_LET_DEPTH {
            let message = format!("let '{name}' is more than {MAX_LET_DEPTH} levels deep");
            self.once(Code::ElabLimit, decl, message);
            return false;
        }
        self.count_expansion(decl)
    }

    fn count_expansion(&mut self, of: &SyntaxNode) -> bool {
        self.expansions += 1;
        if self.expansions == MAX_EXPANSIONS + 1 {
            let message =
                format!("more than {MAX_EXPANSIONS} lets and default arguments are expanded");
            self.once(Code::ElabLimit, of, message);
        }
        self.expansions <= MAX_EXPANSIONS
    }

    pub(crate) fn once(&mut self, code: Code, at: &SyntaxNode, message: String) {
        if let Some(span) = self.lib.span(at).filter(|s| self.const_seen.insert(*s)) {
            self.diag(code, Some(span), message);
        }
    }

    /// Reads a part of the header of a function or task; `None`, reported,
    /// for one that needs itself.
    pub(crate) fn read_header<T>(
        &mut self,
        part: Header,
        frames: &[FrameId],
        node: &SyntaxNode,
        read: impl FnOnce(&mut Self) -> T,
    ) -> Option<T> {
        let same =
            |(p, n, f): &(Header, SyntaxNode, Vec<FrameId>)| *p == part && n == node && f == frames;
        let again = self.headers.iter().any(same);
        if self.headers.is_empty() {
            self.headers_read = 0;
        }
        self.headers_read += 1;
        let many = self.headers_read > MAX_HEADERS;
        if again || many || self.headers.len() >= MAX_HEADER_DEPTH {
            let name = ast::name_of(node).unwrap_or_default();
            let (what, itself, need) = match part {
                Header::Result => ("result type", "depends on itself", "needs"),
                Header::Arguments => ("argument types", "depend on themselves", "need"),
            };
            if again {
                self.once(
                    Code::RecursiveDef,
                    node,
                    format!("{what} of '{name}' {itself}"),
                );
            } else if !many || self.headers_read == MAX_HEADERS + 1 {
                let message = format!("{what} of '{name}' {need} too many other functions");
                self.once(Code::ElabLimit, node, message);
            }
            return None;
        }
        self.headers.push((part, node.clone(), frames.to_vec()));
        let out = read(self);
        self.headers.pop();
        Some(out)
    }

    fn bind_let(
        &mut self,
        env: &Env,
        decl: &SyntaxNode,
        frames: Vec<FrameId>,
        call: Option<&SyntaxNode>,
    ) -> Option<(SyntaxNode, Env)> {
        let body = ast::last_expr(decl)?;
        let mut decl_env = env.inside(&frames, decl);
        // A let in a block is only used there, and sees what the block has.
        let of_block = |n: SyntaxNode| {
            use SyntaxKind::*;
            matches!(n.kind(), SeqBlock | ParBlock | FunctionDecl | TaskDecl)
        };
        if decl.parent().is_some_and(of_block) {
            decl_env.locals.clone_from(&env.locals);
        }
        let mut ordered = Vec::new();
        let mut named = HashMap::new();
        if let Some(list) = call.and_then(|c| ast::child(c, SyntaxKind::ArgList)) {
            for a in list.children() {
                let value = ast::first_expr(&a);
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
                None => (ast::first_expr(&port)?, decl_env.clone()),
            };
            lets.push(LetArg {
                name,
                actual,
                env: at,
                ty,
            });
        }
        let lets = Rc::new(lets);
        Some((body, Env { lets, ..decl_env }))
    }

    /// A function or task called through an interface port, an instance or a
    /// generate block: `b.mix(a)`.
    pub(crate) fn member_subroutine(&mut self, env: &Env, call: &SyntaxNode) -> Option<Sym> {
        let member = call
            .children()
            .next()
            .filter(|n| n.kind() == SyntaxKind::MemberExpr)?;
        let base = ast::first_expr(&member)?;
        let name = ast::name_of(&member)?;
        let frame = match self.resolve(env, &base)? {
            Res::Instance(id, _) => self.inst_frame(id)?,
            Res::Block(frame, _) => frame,
            _ => return None,
        };
        match self.frames[frame].names.get(&name).cloned()? {
            s @ (Sym::Func { .. } | Sym::Task { .. }) => Some(s),
            _ => None,
        }
    }

    /// The arguments of a function or task declaration, from an ANSI argument
    /// list or from argument declarations in the body (LRM 13.3).
    pub(crate) fn formals(&mut self, def_env: &Env, node: &SyntaxNode) -> Vec<Formal> {
        self.read_header(Header::Arguments, &def_env.frames, node, |e| {
            e.declared_formals(def_env, node)
        })
        .unwrap_or_default()
    }

    fn declared_formals(&mut self, def_env: &Env, node: &SyntaxNode) -> Vec<Formal> {
        use SyntaxKind::*;
        let mut formals: Vec<Formal> = Vec::new();
        if let Some(list) = ast::child(node, TfPortList) {
            let mut dir = Direction::In;
            let mut by_ref = false;
            let mut prev = Ty::logic(1, false);
            for port in ast::children(&list, TfPort) {
                let given = direction(&port);
                if let Some(given) = given {
                    dir = given;
                    by_ref = ast::has_token(&port, KwRef);
                }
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
                        by_ref,
                        default: ast::last_expr(&port),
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
                    by_ref: ast::has_token(&decl, KwRef),
                    default: None,
                });
            }
        }
        formals
    }

    /// What a call gives each argument, by position or by name (LRM 13.5.4).
    pub(crate) fn actuals(
        &mut self,
        env: &Env,
        callee: &[FrameId],
        formals: &[Formal],
        call: &SyntaxNode,
    ) -> Vec<Option<Actual>> {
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
                .and_then(ast::first_expr)
                .map(Actual::Given)
                .or_else(|| {
                    let x = f.default.clone()?;
                    if env.open.contains(&x) {
                        let message = format!("default value of argument '{}' uses itself", f.name);
                        self.once(Code::RecursiveDef, &x, message);
                        return None;
                    }
                    if !env.open.is_empty() && !self.count_expansion(&x) {
                        return None;
                    }
                    let at = env.inside(callee, &x);
                    Some(Actual::Default(x, at))
                })
        };
        let actuals: Vec<Option<Actual>> = formals.iter().enumerate().map(given).collect();
        self.check_arguments(formals, &args, &actuals, call);
        actuals
    }

    /// LRM 13.5.3: every argument without a default is given, and no other.
    fn check_arguments(
        &mut self,
        formals: &[Formal],
        args: &[SyntaxNode],
        actuals: &[Option<Actual>],
        call: &SyntaxNode,
    ) {
        if formals.is_empty() {
            return;
        }
        let ordered = args.iter().filter(|a| a.kind() == SyntaxKind::OrderedArg);
        let extra = ordered.count() > formals.len();
        let mut names = args.iter().filter(|a| a.kind() == SyntaxKind::NamedArg);
        let unknown = names.find_map(|a| {
            let name = ast::name_of(a)?;
            formals.iter().all(|f| f.name != name).then_some(name)
        });
        let missing = formals.iter().zip(actuals);
        let missing = missing.filter(|(f, a)| a.is_none() && f.default.is_none());
        let missing = missing.map(|(f, _)| f.name.as_str()).next();
        let message = match (extra, unknown, missing) {
            (true, ..) => format!("call has more than {} arguments", formals.len()),
            (_, Some(name), _) => format!("call names '{name}', which is not an argument"),
            (_, _, Some(name)) => format!("call has no value for argument '{name}'"),
            _ => return,
        };
        self.once(Code::CallArgs, call, message);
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
            automatic: is_automatic(&callee.node),
            ..Effects::default()
        };
        let mut called = Vec::new();
        for item in body_items(&callee.node) {
            out.writes.extend(changed(&item));
            own.extend(declared(&item));
            for n in item.descendants() {
                out.size += 1;
                match n.kind() {
                    TimingStmt | WaitStmt => out.beyond_reach = true,
                    NameExpr => {
                        let used: Vec<String> = roots(&n)
                            .into_iter()
                            .filter(|name| !is_inner(&n, &item, name))
                            .collect();
                        if n.parent().is_some_and(|p| p.kind() == MemberExpr) {
                            out.paths.extend(used.iter().cloned());
                        }
                        out.uses.extend(used);
                    }
                    _ => {}
                }
            }
            for call in calls_in(&item) {
                let through = self.assigned_by_call(&def_env, &call).0.into_iter();
                out.writes
                    .extend(through.filter(|name| !is_inner(&call, &item, name)));
                called.push(call);
            }
        }
        out.writes.retain(|n| !own.contains(n));
        out.uses.retain(|n| !own.contains(n));
        out.paths.retain(|n| !own.contains(n));
        // The names the subroutines it calls use are outside names there, also
        // where a local here has the same name.
        for call in &called {
            let Some(callee) = self.callee(&def_env, call) else {
                continue;
            };
            let e = self.effects_of(&callee);
            out.writes.extend(e.writes.iter().cloned());
            out.uses.extend(e.uses.iter().cloned());
            out.paths.extend(e.paths.iter().cloned());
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
            let actuals = self.actuals(env, &callee.frames, &formals, call);
            for (f, a) in formals.iter().zip(actuals) {
                if let (true, Some(Actual::Given(x))) = (f.dir != Direction::In, a) {
                    through.extend(roots(&x));
                }
            }
        }
        (through, effects.writes.clone())
    }

    /// What `changed` finds in `s`, and what `s` changes through calls.
    pub(crate) fn all_changed(&mut self, env: &Env, s: &SyntaxNode) -> BTreeSet<String> {
        let mut out = changed(s);
        for call in calls_in(s) {
            let (through, by_name) = self.assigned_by_call(env, &call);
            let through = through.into_iter();
            out.extend(through.filter(|name| !is_inner(&call, s, name)));
            out.extend(by_name);
        }
        out
    }

    /// The variables of the module that the calls in `s` assign by name.
    pub(crate) fn changed_by_calls(&mut self, env: &Env, s: &SyntaxNode) -> BTreeSet<String> {
        let calls = calls_in(s);
        calls
            .iter()
            .flat_map(|c| self.assigned_by_call(env, c).1)
            .collect()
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
            && !e
                .uses
                .iter()
                .any(|n| match self.lookup_frames(&callee.frames, n) {
                    Some(Sym::Signal { id, .. }) => id.is_some(),
                    Some(
                        Sym::IfacePort { .. }
                        | Sym::Instance(_)
                        | Sym::InstArray(_)
                        | Sym::GenBlock(_)
                        | Sym::GenArray(_),
                    ) => true,
                    Some(_) => false,
                    None => e.paths.contains(n),
                })
    }

    /// Starts a statement: what the calls in its expressions do is collected
    /// until `end_statement`.
    pub(crate) fn start_statement(&mut self) -> Outer {
        Outer {
            before: self.inlining.before.replace(Vec::new()),
            repeated: std::mem::take(&mut self.inlining.repeated),
            at_once: std::mem::take(&mut self.inlining.at_once),
        }
    }

    /// What the calls in the statement do before it.
    pub(crate) fn end_statement(&mut self, outer: Outer) -> Vec<Stmt> {
        self.inlining.repeated = outer.repeated;
        self.inlining.at_once = outer.at_once;
        let steps = std::mem::replace(&mut self.inlining.before, outer.before);
        steps.into_iter().flatten().map(|s| s.stmt).collect()
    }

    /// Whether statements can run before the current one for what its
    /// expressions change.
    fn takes_steps(&self) -> bool {
        self.inlining.repeated == 0 && self.inlining.before.is_some()
    }

    fn add_step(&mut self, stmt: Stmt, outside: bool) {
        let before = self.inlining.before.get_or_insert_default();
        before.push(Step { stmt, outside });
    }

    /// A local of its own for a value that the current statement uses.
    fn own_local(&mut self, name: &str, like: &Expr) -> Expr {
        self.inlining.results += 1;
        Expr {
            kind: ExprKind::Local(format!("{name}#{}", self.inlining.results)),
            width: like.width,
            signed: like.signed,
            span: like.span,
        }
    }

    /// Lowers an expression in which increments and assignments take effect
    /// at once.
    pub(crate) fn lower_at_once(&mut self, f: impl FnOnce(&mut Self) -> Expr) -> Expr {
        self.inlining.at_once += 1;
        let e = f(self);
        self.inlining.at_once -= 1;
        e
    }

    /// Lowers an operand that is only evaluated when `cond` is `when`
    /// (LRM 11.3.5), so that what it changes only changes then. Returns both.
    pub(crate) fn lower_under(
        &mut self,
        cond: Expr,
        when: bool,
        operand: impl FnOnce(&mut Self) -> Expr,
    ) -> (Expr, Expr) {
        let before = self.inlining.before.as_mut().map(std::mem::take);
        let value = self.lower_at_once(operand);
        let Some(before) = before else {
            return (cond, value);
        };
        let steps = self.inlining.before.replace(before).unwrap_or_default();
        if !steps.iter().any(|s| s.outside) {
            self.inlining.before.get_or_insert_default().extend(steps);
            return (cond, value);
        }
        // What the operand changes can be what the condition reads.
        let span = cond.span;
        let place = self.own_local("condition", &cond);
        self.add_step(assign(vec![place.clone()], cond, span), false);
        for Step { stmt, outside } in steps {
            let guarded = |stmt| Stmt::If {
                cond: match when {
                    true => place.clone(),
                    false => not(place.clone()),
                },
                then_branch: Box::new(stmt),
                else_branch: None,
                qualifier: Qualifier::None,
            };
            let stmt = if outside { guarded(stmt) } else { stmt };
            self.add_step(stmt, outside);
        }
        (place, value)
    }

    /// The value of an increment or decrement that takes effect at once;
    /// `None` where it cannot.
    pub(crate) fn step_at_once(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        x: &SyntaxNode,
        span: Span,
    ) -> Option<Expr> {
        if self.inlining.at_once == 0 || !self.takes_steps() || !may_be_target(x) {
            return None;
        }
        let targets = self.output(env, x, span);
        let cur = self.lower_expr(env, x, span);
        let place = self.own_local("value", &cur);
        let new = stepped(cur.clone(), e, span);
        let (value, left) = match is_prefix(e) {
            true => (new, place.clone()),
            false => (cur, stepped(place.clone(), e, span)),
        };
        self.add_step(assign(vec![place.clone()], value, span), false);
        self.add_step(assign(targets, left, span), true);
        Some(place)
    }

    /// Carries out an assignment in an expression at once; whether it can.
    pub(crate) fn assign_at_once(&mut self, env: &Env, e: &SyntaxNode, span: Span) -> bool {
        if self.inlining.at_once == 0 || !self.takes_steps() {
            return false;
        }
        for name in ast::first_expr(e).as_ref().map(roots).unwrap_or_default() {
            self.lose(env, &name);
        }
        if let Some((lhs, rhs, _)) = self.assignment_parts(env, e, span) {
            self.add_step(assign(lhs, rhs, span), true);
        }
        true
    }

    /// A function or task called as a statement.
    pub(crate) fn lower_call_stmt(&mut self, env: &Env, call: &SyntaxNode, span: Span) -> Stmt {
        if let Some(callee) = self.callee(env, call) {
            if let Some(mut called) = self.expand(env, call, &callee, span) {
                called.body.append(&mut called.outputs);
                return Stmt::Block(called.body);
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
        let actuals = self.actuals(env, &callee.frames, &formals, call);
        let mut args = Vec::new();
        for (f, a) in formals.iter().zip(&actuals) {
            let (env, x) = match a {
                Some(Actual::Given(x)) => (env, x),
                Some(Actual::Default(x, at)) if f.dir == Direction::In => (at, x),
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
    /// before the statement. Where that is not possible, what it assigns
    /// becomes unknown.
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
        let called = match self.takes_steps() {
            true => self.expand(env, call, callee, span),
            false => None,
        };
        if let Some(Called {
            mut body,
            outputs,
            result: Some(result),
        }) = called
        {
            let name = ast::name_of(&callee.node).unwrap_or_default();
            let own = self.own_local(
                &format!("{name}()"),
                &value(ExprKind::Const(LogicVec::xs(1))),
            );
            body.push(assign(vec![own.clone()], result, span));
            let writes = !self.effects_of(callee).writes.is_empty();
            if writes && self.inlining.at_once > 0 {
                self.add_step(assign(vec![own.clone()], unset(&ret, span), span), false);
                self.add_step(Stmt::Block(body), true);
            } else {
                body.into_iter().for_each(|s| self.add_step(s, writes));
            }
            outputs.into_iter().for_each(|s| self.add_step(s, true));
            return own;
        }
        let name = ast::name_of(&callee.node).unwrap_or_default();
        let message =
            format!("call of '{name}' is not followed, what it returns and assigns is unknown");
        self.diag(Code::Unfollowed, Some(span), message);
        let args = self.sys_args(call);
        let args: Vec<Expr> = args.iter().map(|x| self.lower_expr(env, x, span)).collect();
        for place in self.places_of_call(env, call, callee, span) {
            let unknown = Expr {
                kind: ExprKind::Opaque([&args[..], std::slice::from_ref(&place)].concat()),
                width: place.width,
                signed: false,
                span,
            };
            if self.inlining.before.is_some() {
                self.add_step(assign(vec![place], unknown, span), true);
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
        let actuals = self.actuals(env, &callee.frames, &formals, call);
        for (f, a) in formals.iter().zip(actuals) {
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

    /// The variable of the module that each `ref` argument is another name of
    /// (LRM 13.5.2). Other ones are copied, which differs when the call
    /// reaches the variable in a second way.
    fn references(
        &mut self,
        env: &Env,
        formals: &[Formal],
        actuals: &[Option<Actual>],
        effects: &Effects,
        span: Span,
    ) -> Vec<Option<Sym>> {
        let given: Vec<Vec<String>> = actuals
            .iter()
            .map(|a| match a {
                Some(Actual::Given(x)) => roots(x),
                _ => Vec::new(),
            })
            .collect();
        let mut out = Vec::new();
        for (i, f) in formals.iter().enumerate() {
            out.push(None);
            let (true, [name], Some(Actual::Given(x))) = (f.by_ref, &given[i][..], &actuals[i])
            else {
                continue;
            };
            let sym = self.lookup(env, name);
            let of_module = matches!(sym, Some(Sym::Signal { id: Some(_), .. }));
            if let Some(Sym::Signal { ty, id: Some(_) }) = &sym {
                if x.kind() == SyntaxKind::NameExpr && types_match(ty, &f.ty) {
                    if f.dir != Direction::In {
                        self.lose(env, name);
                    }
                    out[i] = sym;
                    continue;
                }
            }
            let is_changed = |f: &Formal| f.dir != Direction::In;
            let place = self.lower_lhs(env, x, span);
            let mut shared = false;
            for (k, (g, names)) in formals.iter().zip(&given).enumerate() {
                let (true, Some(Actual::Given(y))) = (names.contains(name), &actuals[k]) else {
                    continue;
                };
                if k != i && (is_changed(f) || is_changed(g)) {
                    let other = self.lower_lhs(env, y, span);
                    shared |= !other.iter().all(|a| place.iter().all(|b| apart(a, b)));
                }
            }
            let by_name = is_changed(f) && effects.uses.contains(name);
            let by_name = of_module && (by_name || effects.writes.contains(name));
            if by_name || shared {
                let message = format!(
                    "reference '{}' to '{name}' is not followed, the call uses '{name}' in another way too",
                    f.name
                );
                self.diag(Code::Unfollowed, Some(span), message);
            }
        }
        out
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

    /// The statements a call stands for (LRM 13.5). `None` for a recursive
    /// call and for a body with delays.
    fn expand(
        &mut self,
        env: &Env,
        call: &SyntaxNode,
        callee: &Callee,
        span: Span,
    ) -> Option<Called> {
        self.note_call(&callee.node, &callee.frames);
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
        let actuals = self.actuals(env, &callee.frames, &formals, call);
        let automatic = effects.automatic;
        let again = automatic || self.inlining.prefixes.iter().any(|(n, _)| n == node);
        let prefix = self.prefix_of(node);
        let local = |name: &str, ty: &Ty| Expr {
            kind: ExprKind::Local(format!("{prefix}{name}")),
            width: total_width(ty).max(1),
            signed: ty.signed && ty.unpacked.is_empty(),
            span,
        };
        let assigned = self.all_changed(&def_env, node);
        let same = self.references(env, &formals, &actuals, &effects, span);
        let mut frame = Frame::default();
        let mut out = Vec::new();
        for ((f, a), same) in formals.iter().zip(&actuals).zip(&same) {
            if let Some(same) = same {
                frame.names.insert(f.name.clone(), same.clone());
                continue;
            }
            let mut sym = Sym::Signal {
                ty: f.ty.clone().into(),
                id: None,
            };
            let source = match a {
                Some(Actual::Given(x)) => Some((env, x)),
                Some(Actual::Default(x, at)) => Some((at, x)),
                None => None,
            };
            if again && f.dir == Direction::Out {
                // Not what the call before this one left.
                out.push(assign(
                    vec![local(&f.name, &f.ty)],
                    starting(&f.ty, span),
                    span,
                ));
            }
            if let (Some((env, x)), true) = (source, f.dir != Direction::Out) {
                let fixed = f.dir == Direction::In && !assigned.contains(&f.name);
                if fixed && self.is_const(env, x) {
                    let value = self.eval_to(env, x, &f.ty);
                    if let Value::Logic(_) | Value::Array(_) = value {
                        sym = Sym::constant(value, f.ty.clone());
                    }
                }
                if matches!(sym, Sym::Signal { .. }) {
                    let value = self.lower_to(env, x, &f.ty, span);
                    out.push(assign(vec![local(&f.name, &f.ty)], value, span));
                }
            }
            frame.automatic.extend(automatic.then(|| f.name.clone()));
            frame.names.insert(f.name.clone(), sym);
        }
        let mut result = None;
        let mut ret = None;
        if let (SyntaxKind::FunctionDecl, Some(name)) = (node.kind(), ast::name_of(node)) {
            let ty = self.function_return_ty(&callee.frames, node);
            if ty.width() > 0 {
                let place = local(&name, &ty);
                out.push(assign(vec![place.clone()], starting(&ty, span), span));
                result = Some(place);
            }
            ret = Some(ty.clone());
            frame.names.insert(
                name,
                Sym::Signal {
                    ty: ty.into(),
                    id: None,
                },
            );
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
            automatic,
            end,
            result: result.clone(),
        });
        let items = body_items(node);
        let left = again && !automatic;
        for d in items.iter().filter(|d| left && is_plain_variable(d)) {
            self.local_decl(&mut inner, d);
            let names = ast::children(d, SyntaxKind::Declarator).filter_map(|d| ast::name_of(&d));
            for name in names.filter(|n| !types_argument(d, n)) {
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
        let mut outputs = Vec::new();
        for ((f, a), same) in formals.iter().zip(&actuals).zip(&same) {
            let written = f.dir != Direction::In && same.is_none();
            if let (true, Some(Actual::Given(x))) = (written, a) {
                let lhs = self.output(env, x, span);
                outputs.push(assign(lhs, local(&f.name, &f.ty), span));
            }
        }
        Some(Called {
            body: out,
            outputs,
            result,
        })
    }

    /// Whether a variable declared here has no value when its declaration is
    /// reached.
    pub(crate) fn declares_unset(&self, decl: &SyntaxNode) -> bool {
        let open = self.inlining.open.last();
        let automatic = open.map_or_else(|| is_automatic(decl), |o| o.automatic);
        let own = ast::has_token(decl, SyntaxKind::KwAutomatic);
        (own || automatic || self.inlining.alone) && !ast::has_token(decl, SyntaxKind::KwStatic)
    }

    /// Whether a variable declared here is a static one of an `always`
    /// procedure (LRM 6.21).
    pub(crate) fn is_static_of_process(&self, decl: &SyntaxNode) -> bool {
        let inside = self.inlining.alone || !self.inlining.open.is_empty();
        self.timing.is_some() && !inside && !self.declares_unset(decl)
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

/// LRM 6.21, 13.3.1, 13.4.2: whether the variables of a subroutine, or those
/// in the blocks of a module, are automatic unless they say otherwise.
pub(crate) fn is_automatic(node: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    let is_scope = |n: &SyntaxNode| {
        matches!(
            n.kind(),
            FunctionDecl | TaskDecl | ModuleDecl | InterfaceDecl | PackageDecl
        )
    };
    let mut scopes = node.ancestors().filter(is_scope);
    scopes
        .find_map(|n| match ast::has_token(&n, KwAutomatic) {
            true => Some(true),
            false => ast::has_token(&n, KwStatic).then_some(false),
        })
        .unwrap_or(false)
}

/// Whether two targets have no bit in common.
fn apart(a: &Expr, b: &Expr) -> bool {
    let ends = |lsb: &u32, e: &Expr| lsb.saturating_add(e.width);
    let same = match (&a.kind, &b.kind) {
        (ExprKind::Signal { signal: s, lsb: i }, ExprKind::Signal { signal: t, lsb: k }) => {
            s == t && ends(i, a) > *k && ends(k, b) > *i
        }
        (ExprKind::LocalBits { name: s, lsb: i }, ExprKind::LocalBits { name: t, lsb: k }) => {
            s == t && ends(i, a) > *k && ends(k, b) > *i
        }
        _ => true,
    };
    !same
}

/// Whether a declaration makes variables that are new in every call and have
/// no value yet.
fn is_plain_variable(decl: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    decl.kind() == DataDecl
        && !ast::has_token(decl, KwStatic)
        && ast::children(decl, Declarator).all(|d| !ast::has_expr(&d))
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
