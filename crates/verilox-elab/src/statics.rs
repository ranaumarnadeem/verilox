// SPDX-License-Identifier: Apache-2.0
//! Static variables that a procedure reads before it assigns them: they keep
//! their value from one run to the next (LRM 6.21), as a signal does.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::rc::Rc;

use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::internal::{below, GreenNodeData};
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::check::Res;
use crate::cover::{covers_all, declared_full};
use crate::elab::Elab;
use crate::ir::{BinaryOp, Expr, ExprKind, Process, ProcessKind, SignalId, Stmt, UnaryOp};
use crate::lower::starting;
use crate::scope::{Env, FrameId};
use crate::ty::Ty;
use crate::{InstanceId, Signal, SignalKind};

/// A static variable declared in an `always` procedure.
pub(crate) struct Static {
    /// Its name in the IR, and the number it has there when a block before
    /// its own has a variable of that name.
    local: String,
    number: u32,
    /// Its hierarchical name.
    path: String,
    /// How many names it has without the scope of the procedure.
    names: usize,
    /// Whether something outside of its block reads it.
    shared: bool,
    ty: Ty,
    span: Span,
    /// The value it is declared with, other than the defaults of its type.
    init: Option<Expr>,
}

/// The bits of each variable that every path so far assigns on which the
/// flags of the jumps in the key are not set.
type Done = BTreeMap<(String, BTreeSet<String>), Vec<(u32, u32)>>;

fn add(bits: &mut Vec<(u32, u32)>, low: u32, end: u32) {
    bits.push((low, end));
    bits.sort_unstable();
    let mut joined: Vec<(u32, u32)> = Vec::new();
    for (low, end) in bits.drain(..) {
        match joined.last_mut() {
            Some(last) if low <= last.1 => last.1 = last.1.max(end),
            _ => joined.push((low, end)),
        }
    }
    *bits = joined;
}

/// What is in both.
fn meet(a: &mut Done, b: &Done) {
    for (key, bits) in a {
        let other = b.get(key).map_or(&[][..], Vec::as_slice);
        let both = bits.iter().flat_map(|(low, end)| {
            let part = move |o: &(u32, u32)| (o.0.max(*low), o.1.min(*end));
            other.iter().map(part).filter(|(low, end)| low < end)
        });
        *bits = both.collect();
    }
}

/// Finds the variables that are read with bits no path has to have assigned.
struct Reads<'a> {
    statics: &'a [Static],
    /// Whether the procedure runs on a clock edge.
    clocked: bool,
    kept: BTreeSet<String>,
    assigned: BTreeSet<String>,
    /// The flags of the jumps that the statement is not skipped by.
    unset: BTreeSet<String>,
}

impl Reads<'_> {
    fn is_static(&self, name: &str) -> bool {
        self.statics.iter().any(|s| s.local == name)
    }

    fn read(&mut self, name: &str, low: u32, width: u32, done: &Done) {
        if !self.is_static(name) || self.kept.contains(name) {
            return;
        }
        let end = low.saturating_add(width);
        let here = done
            .iter()
            .filter(|((n, unset), _)| n == name && unset.is_subset(&self.unset));
        let mut bits = Vec::new();
        for (low, end) in here.flat_map(|(_, bits)| bits) {
            add(&mut bits, *low, *end);
        }
        if !bits.iter().any(|b| b.0 <= low && end <= b.1) {
            self.kept.insert(name.to_string());
        }
    }

    fn expr(&mut self, e: &Expr, done: &Done) {
        e.visit(&mut |e| match &e.kind {
            ExprKind::Local(name) => self.read(name, 0, e.width, done),
            ExprKind::LocalBits { name, lsb } => self.read(name, *lsb, e.width, done),
            _ => {}
        });
    }

    fn target(&mut self, e: &Expr, blocking: bool, done: &mut Done) {
        let (name, low) = match &e.kind {
            ExprKind::Local(name) => (name, 0),
            ExprKind::LocalBits { name, lsb } => (name, *lsb),
            ExprKind::Dynamic { index, .. } => return self.expr(index, done),
            ExprKind::Slice { base, .. } => return self.part(base, blocking, done),
            ExprKind::Select { base, index, .. } => {
                self.expr(index, done);
                return self.part(base, blocking, done);
            }
            _ => return,
        };
        if name.starts_with('$') {
            return done.retain(|(_, unset), _| !unset.contains(name));
        }
        if !self.is_static(name) {
            return;
        }
        self.assigned.insert(name.clone());
        match blocking {
            true => {
                let key = (name.clone(), self.unset.clone());
                let end = low.saturating_add(e.width);
                add(done.entry(key).or_default(), low, end);
            }
            false => drop(self.kept.insert(name.clone())),
        }
    }

    /// A target of which only a part is assigned.
    fn part(&mut self, e: &Expr, blocking: bool, done: &mut Done) {
        let mut own = done.clone();
        self.target(e, blocking, &mut own);
    }

    /// An `if` with the ones in its `else` branches; with `full` one of the
    /// conditions holds.
    fn if_chain(&mut self, s: &Stmt, full: bool, done: &mut Done) {
        let Stmt::If {
            cond,
            then_branch,
            else_branch,
            qualifier,
            ..
        } = s
        else {
            return self.stmt(s, done);
        };
        let full = full || (!self.clocked && declared_full(*qualifier, else_branch.as_deref()));
        self.expr(cond, done);
        if full && else_branch.is_none() {
            return self.stmt(then_branch, done);
        }
        if let Some(flags) = unset_flags(cond) {
            let around = self.unset.clone();
            self.unset.extend(flags);
            self.stmt(then_branch, done);
            self.unset = around;
            return;
        }
        let mut other = done.clone();
        self.stmt(then_branch, done);
        if let Some(s) = else_branch {
            self.if_chain(s, full, &mut other);
        }
        meet(done, &other);
    }

    fn stmt(&mut self, s: &Stmt, done: &mut Done) {
        match s {
            Stmt::Assign {
                lhs, rhs, blocking, ..
            } => {
                self.expr(rhs, done);
                lhs.iter().for_each(|e| self.target(e, *blocking, done));
            }
            Stmt::If { .. } => self.if_chain(s, false, done),
            Stmt::Case {
                selector,
                items,
                default,
                kind,
                full,
                ..
            } => {
                self.expr(selector, done);
                let labels: Vec<&Expr> = items.iter().flat_map(|i| &i.labels).collect();
                let full = *full || default.is_some() || covers_all(selector, &labels, *kind);
                let mut out: Option<Done> = (!full).then(|| done.clone());
                for i in items {
                    i.labels.iter().for_each(|l| self.expr(l, done));
                }
                for s in items.iter().map(|i| &i.body).chain(default.as_deref()) {
                    let mut own = done.clone();
                    self.stmt(s, &mut own);
                    match &mut out {
                        Some(out) => meet(out, &own),
                        None => out = Some(own),
                    }
                }
                *done = out.unwrap_or_default();
            }
            Stmt::Block(v) => v.iter().for_each(|s| self.stmt(s, done)),
            Stmt::Loop { body, .. } => self.stmt(body, &mut done.clone()),
            Stmt::Return(Some(e)) => self.expr(e, done),
            Stmt::Call(name, args) if !name.starts_with('$') => {
                args.iter().for_each(|e| self.target(e, true, done));
            }
            _ => {}
        }
    }
}

/// The flags of the condition of [`guarded`](crate::unroll::guarded).
fn unset_flags(cond: &Expr) -> Option<Vec<String>> {
    let ExprKind::Unary(UnaryOp::LogNot, any) = &cond.kind else {
        return None;
    };
    let mut flags = Vec::new();
    let mut open = vec![&**any];
    while let Some(e) = open.pop() {
        match &e.kind {
            ExprKind::Binary(BinaryOp::LogOr, a, b) => open.extend([&**a, &**b]),
            ExprKind::Local(name) if name.starts_with('$') => flags.push(name.clone()),
            _ => return None,
        }
    }
    Some(flags)
}

/// The last names of a hierarchical name, outermost first, up to a select
/// such as the index of a generate loop.
fn last_names(e: &SyntaxNode) -> Vec<String> {
    let mut names = Vec::new();
    let mut at = Some(e.clone());
    while let Some(e) = at.take() {
        match e.kind() {
            SyntaxKind::MemberExpr => {
                names.extend(ast::name_of(&e));
                at = ast::first_expr(&e);
            }
            SyntaxKind::NameExpr => names.extend(ast::path_segments(&e).pop()),
            _ => {}
        }
    }
    names.reverse();
    names
}

fn is_procedure(item: &SyntaxNode) -> bool {
    matches!(
        item.kind(),
        SyntaxKind::AlwaysConstruct | SyntaxKind::InitialConstruct | SyntaxKind::FinalConstruct
    )
}

/// The variables of named blocks in the procedures of a module, with the names
/// of the blocks (LRM 9.3.5).
fn block_variables(module: &SyntaxNode) -> HashSet<Vec<String>> {
    let mut declared = HashSet::new();
    // Most modules have no such block, which the green tree tells at once.
    let has = |n: &GreenNodeData, kind| {
        let mut nodes = n.children().filter_map(|c| c.into_node());
        nodes.any(|c| SyntaxKind::from_raw(c.kind().0) == kind)
    };
    let mut blocks = below(module.green()).filter_map(|e| e.into_node());
    let named = blocks.any(|n| {
        SyntaxKind::from_raw(n.kind().0) == SyntaxKind::SeqBlock
            && has(n, SyntaxKind::Name)
            && has(n, SyntaxKind::DataDecl)
    });
    if !named {
        return declared;
    }
    for item in module.descendants().filter(is_procedure) {
        let blocks = item.descendants();
        for block in blocks.filter(|n| n.kind() == SyntaxKind::SeqBlock) {
            if ast::name_of(&block).is_none() {
                continue;
            }
            let around = block.ancestors().take_while(|n| *n != item);
            let mut path: Vec<String> = around
                .filter(|n| n.kind() == SyntaxKind::SeqBlock)
                .filter_map(|n| ast::name_of(&n))
                .collect();
            path.reverse();
            for d in ast::children(&block, SyntaxKind::DataDecl) {
                let names = ast::children(&d, SyntaxKind::Declarator);
                declared.extend(names.filter_map(|n| ast::name_of(&n)).map(|n| {
                    let block = path.iter().cloned();
                    block.chain([n]).collect::<Vec<_>>()
                }));
            }
        }
    }
    declared
}

impl Elab<'_> {
    /// Notes the variables of blocks in `module` that are read from outside,
    /// and returns whether there are any.
    pub(crate) fn find_shared(&mut self, module: &SyntaxNode) -> bool {
        if !self.shared_in.contains_key(module) {
            let mut found = block_variables(module);
            if !found.is_empty() {
                let paths = self.named_paths();
                found.retain(|d| paths.iter().any(|n| n.ends_with(d)));
            }
            self.shared_in.insert(module.clone(), Rc::new(found));
        }
        self.shared = self.shared_in.get(module).cloned().unwrap_or_default();
        !self.shared.is_empty()
    }

    fn named_paths(&mut self) -> Rc<HashSet<Vec<String>>> {
        let units = &self.lib.units;
        let paths = self.paths.get_or_insert_with(|| {
            let nodes = units.iter().flat_map(|u| u.root.descendants());
            let members = nodes.filter(|n| n.kind() == SyntaxKind::MemberExpr);
            Rc::new(members.map(|e| last_names(&e)).collect())
        });
        Rc::clone(paths)
    }

    /// What `name` is in the blocks at the path `within` of the procedures of
    /// instance `id`.
    pub(crate) fn in_block(&self, id: InstanceId, within: &str, name: &str) -> Option<Res> {
        let path = match within {
            "" => name.to_string(),
            _ => format!("{within}.{name}"),
        };
        let signals = &self.instances[id].signals;
        let variables = signals.iter().enumerate().filter(|(_, s)| s.in_block > 0);
        for (at, s) in variables {
            let rest = s.name.strip_prefix(&path);
            match rest {
                Some("") => {
                    let (ty, dir, id) = (s.ty.clone(), None, Some(SignalId::new(id, at)));
                    return Some(Res::Signal {
                        ty: ty.into(),
                        dir,
                        id,
                    });
                }
                Some(rest) if rest.starts_with('.') => return Some(Res::Blocked(id, path)),
                _ => {}
            }
        }
        None
    }

    /// What `name` is in the procedures of the generate block of `frame`,
    /// reached through the instance `via`.
    pub(crate) fn in_generate_block(
        &mut self,
        frame: FrameId,
        via: Option<InstanceId>,
        name: &str,
    ) -> Option<Res> {
        let (inst, scope) = self.block_scopes.get(&frame)?.clone();
        let inst = match via {
            None => inst,
            Some(v) if self.instances[v].module == Some(inst) => v,
            Some(_) => match self.seen_through(via, Res::Instance(inst, None)) {
                Res::Instance(id, _) => id,
                _ => return None,
            },
        };
        let found = self.in_block(inst, &scope, name);
        found.or_else(|| self.has_named_block(inst, name).then_some(Res::Opaque))
    }

    /// Whether a procedure in the module of `id` has a block of this name.
    pub(crate) fn has_named_block(&self, id: InstanceId, name: &str) -> bool {
        let module = self.lib.find(&self.instances[id].definition);
        module.is_some_and(|m| {
            m.node.descendants().any(|n| {
                matches!(n.kind(), SyntaxKind::SeqBlock | SyntaxKind::ParBlock)
                    && ast::name_of(&n).is_some_and(|found| found == name)
            })
        })
    }

    /// Whether `item` declares one of the variables that `find_shared` found.
    pub(crate) fn declares_shared(&self, item: &SyntaxNode) -> bool {
        is_procedure(item)
            && item.descendants().any(|b| {
                let name = ast::name_of(&b).filter(|_| b.kind() == SyntaxKind::SeqBlock);
                name.is_some_and(|n| self.shared.iter().any(|path| path.contains(&n)))
            })
    }

    /// The signal of a variable in a named block of the current module that
    /// `e` names from outside.
    pub(crate) fn shared_variable(&mut self, env: &Env, e: &SyntaxNode) -> Option<(SignalId, Ty)> {
        if self.shared.is_empty() || e.kind() != SyntaxKind::MemberExpr {
            return None;
        }
        let names = last_names(e);
        if !self.shared.iter().any(|path| names.ends_with(path)) {
            return None;
        }
        let path = self.path_name(env, e)?;
        let id = self.current()?;
        let signals = &self.instances[id].signals;
        let mut scopes = env.scope.clone();
        loop {
            let name = scopes.iter().cloned().chain([path.clone()]);
            let name = name.collect::<Vec<_>>().join(".");
            if let Some(at) = signals.iter().position(|s| s.name == name) {
                return Some((SignalId::new(id, at), signals[at].ty.clone()));
            }
            scopes.pop()?;
        }
    }

    /// Whether `e` is the first part of the path to such a variable.
    pub(crate) fn leads_into_block(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        if self.shared.is_empty() {
            return false;
        }
        let around = e.ancestors().skip(1);
        let around: Vec<SyntaxNode> = around.take_while(|n| ast::is_expr(n.kind())).collect();
        around
            .iter()
            .any(|n| self.shared_variable(env, n).is_some())
    }

    /// A hierarchical name with the values of its indices.
    fn path_name(&mut self, env: &Env, e: &SyntaxNode) -> Option<String> {
        match e.kind() {
            SyntaxKind::NameExpr => ast::path_segments(e).pop(),
            SyntaxKind::MemberExpr => {
                let base = self.path_name(env, &ast::first_expr(e)?)?;
                Some(format!("{base}.{}", ast::name_of(e)?))
            }
            SyntaxKind::SelectExpr => {
                let base = self.path_name(env, &ast::first_expr(e)?)?;
                let index = self.try_const(env, &ast::nth_expr(e, 1)?)?;
                Some(format!("{base}[{}]", index.as_i64()?))
            }
            _ => None,
        }
    }

    /// `name` after the names of the blocks around it.
    fn path_here(&self, name: &str) -> Vec<String> {
        let blocks = self.jumps.blocks();
        blocks.chain([name.to_string()]).collect()
    }

    /// Whether `decl` declares the variable `name` of a procedure that runs
    /// once and is read from outside.
    pub(crate) fn is_shared(&self, decl: &SyntaxNode, name: &str) -> bool {
        self.once
            && !self.shared.is_empty()
            && !self.declares_unset(decl)
            && self.shared.contains(&self.path_here(name))
    }

    /// Notes the static variable `name` of a procedure, declared at `span` in
    /// the innermost block, and gives it a name of its own in the IR.
    pub(crate) fn declare_static(
        &mut self,
        env: &mut Env,
        name: &str,
        ty: &Ty,
        span: Span,
        init: Option<Expr>,
    ) {
        let local = env.local_name(name);
        let mut number = 1;
        for s in self.statics.iter().filter(|s| s.local.starts_with(&local)) {
            if s.span == span {
                return env.renumber(name, s.number);
            }
            if s.local == local || s.local[local.len()..].starts_with("##") {
                number = number.max(s.number + 1);
            }
        }
        env.renumber(name, number);
        let path = self.path_here(name);
        let shared = self.shared.contains(&path);
        self.statics.push(Static {
            local: env.local_name(name),
            number,
            path: env.qualify(&path.join(".")),
            names: path.len(),
            shared,
            ty: ty.clone(),
            span,
            init,
        });
    }

    /// Makes signals of the static variables that keep a value in `body`, and
    /// returns the processes that give them the first one.
    pub(crate) fn keep_statics(
        &mut self,
        body: &mut Stmt,
        clocked: bool,
        scope: &str,
    ) -> Vec<Process> {
        let statics = std::mem::take(&mut self.statics);
        let Some(id) = self.current().filter(|_| !statics.is_empty()) else {
            return Vec::new();
        };
        let mut reads = Reads {
            statics: &statics,
            clocked,
            kept: BTreeSet::new(),
            assigned: BTreeSet::new(),
            unset: BTreeSet::new(),
        };
        reads.stmt(body, &mut Done::new());
        let (kept, assigned) = (reads.kept, reads.assigned);
        let is_kept = |s: &Static| {
            s.shared || s.init.is_some() || (kept.contains(&s.local) && assigned.contains(&s.local))
        };
        let mut signals: BTreeMap<String, SignalId> = BTreeMap::new();
        let mut initial = Vec::new();
        for s in statics.into_iter().filter(is_kept) {
            let declared = &mut self.instances[id].signals;
            let mut name = s.path.clone();
            let mut n = 1;
            while declared.iter().any(|d| d.name == name) {
                n += 1;
                name = format!("{}#{n}", s.path);
            }
            let signal = SignalId::new(id, declared.len());
            declared.push(Signal {
                name,
                kind: SignalKind::Var,
                ty: s.ty.clone(),
                implicit: false,
                attributes: crate::list::List::default(),
                span: s.span,
                in_block: if s.names > 1 { s.names } else { 0 },
            });
            let first = || s.ty.has_defaults().then(|| starting(&s.ty, s.span));
            if let Some(rhs) = s.init.or_else(first) {
                let mut place = Expr {
                    kind: ExprKind::Local(s.local.clone()),
                    width: crate::lower::total_width(&s.ty).max(1),
                    signed: s.ty.signed,
                    span: s.span,
                };
                place.name_locals(&|_| Some(signal));
                initial.push(Process {
                    kind: ProcessKind::Initial,
                    implicit: false,
                    events: Vec::new(),
                    body: Stmt::Assign {
                        lhs: vec![place],
                        rhs,
                        blocking: true,
                        span: s.span,
                    },
                    scope: scope.to_string(),
                    span: s.span,
                });
            }
            signals.insert(s.local, signal);
        }
        if !signals.is_empty() {
            body.name_locals(&|name| signals.get(name).copied());
        }
        initial
    }
}
