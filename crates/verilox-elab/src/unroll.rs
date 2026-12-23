// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use verilox_const::LogicVec;
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::check::Res;
use crate::elab::{truth, Elab};
use crate::eval::is_assign_op;
use crate::ir::{BinaryOp, Expr, ExprKind, Qualifier, Stmt, UnaryOp};
use crate::lower::{flatten, total_width};
use crate::scope::{Env, Frame, Sym};
use crate::ty::{dim_size, Ty, Value};

/// Like `UNROLL_NODES`, lower for a fuzzer, which reaches it often.
const UNROLL_LIMIT: u64 = if cfg!(fuzzing) { 1 << 8 } else { 1 << 12 };
/// Iterations that start only under a run-time condition, each nested in the
/// one before.
const NESTED_LIMIT: usize = 256;
/// Syntax nodes the procedural loops of one instance may lower in total
/// while unrolling, each iteration counting its whole loop, so nested loops,
/// long bodies and generate copies do not multiply `UNROLL_LIMIT`.
pub(crate) const UNROLL_NODES: usize = if cfg!(fuzzing) { 1 << 14 } else { 1 << 18 };

/// `break`, `continue` and `disable` of an enclosing block set a flag, a
/// local of the procedure, and the statements they skip run only while it is
/// clear.
#[derive(Default)]
pub(crate) struct Jumps {
    /// Loops and named blocks around the statement being lowered.
    targets: Vec<JumpTarget>,
    /// Flags that statements lowered so far may have set.
    pub raised: Vec<String>,
    count: u32,
    /// Branches with a run-time condition around the statement.
    pub branches: u32,
}

struct JumpTarget {
    /// Name of a block; `None` for a loop.
    block: Option<String>,
    /// Flags that end the block or loop, and that end one iteration.
    stop: String,
    next: String,
    unroll: Option<Unroll>,
}

/// A loop while its iterations are lowered one after the other.
struct Unroll {
    /// Index in `Env::locals` of the frame that holds the loop's variables
    /// as constants.
    frame: usize,
    /// What an assignment to a variable drives; none for a variable that
    /// only the loop sees.
    places: BTreeMap<String, Expr>,
    /// `Jumps::branches` at the loop.
    branches: u32,
    /// Whether the body has jumps, or changes a variable in a branch.
    steered: bool,
    /// A variable that got a value that is not constant.
    lost: Option<String>,
    /// The statements lowered last leave the loop on every path.
    ended: bool,
}

/// A variable that is a constant in each iteration of a loop.
struct Counter {
    name: String,
    ty: Rc<Ty>,
    value: Value,
    place: Option<Expr>,
}

/// What a loop statement consists of, without the variables of a `for`.
pub(crate) struct Parts {
    pub cond: Option<SyntaxNode>,
    pub steps: Vec<SyntaxNode>,
    pub body: Option<SyntaxNode>,
    /// Syntax nodes of the whole loop.
    size: usize,
}

impl Parts {
    pub fn of(s: &SyntaxNode) -> Parts {
        use SyntaxKind::*;
        let mut semis = 0;
        let mut cond = None;
        let mut steps = Vec::new();
        for c in s.children_with_tokens() {
            semis += usize::from(c.kind() == Semi);
            match c.into_node().filter(|n| ast::is_expr(n.kind())) {
                Some(step) if s.kind() == ForStmt && semis > 1 => steps.push(step),
                Some(x) => cond = cond.or(Some(x)),
                None => {}
            }
        }
        Parts {
            cond,
            steps,
            body: s
                .children()
                .filter(|c| !ast::is_expr(c.kind()))
                .filter(|c| !matches!(c.kind(), ForInit | ForeachVars | Attribute))
                .last(),
            size: s.descendants().count(),
        }
    }
}

/// A `foreach` loop variable and the bounds of the dimension it runs over.
pub(crate) struct Index {
    pub name: String,
    left: i64,
    right: i64,
}

/// Values of the variables of a `foreach` loop in iteration `n`, the last
/// one changing fastest; `None` after the last iteration.
pub(crate) fn index_values(indexes: &[Index], mut n: u64) -> Option<Vec<i64>> {
    let mut out = vec![0; indexes.len()];
    for (value, i) in out.iter_mut().zip(indexes).rev() {
        let size = u64::from(dim_size((i.left, i.right)));
        let at = i64::try_from(n % size).ok()?;
        *value = if i.left <= i.right {
            i.left + at
        } else {
            i.left - at
        };
        n /= size;
    }
    (n == 0).then_some(out)
}

fn flag(name: &str, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Local(name.to_string()),
        width: 1,
        signed: false,
        span,
    }
}

fn not(e: Expr) -> Expr {
    Expr {
        width: 1,
        signed: false,
        span: e.span,
        kind: ExprKind::Unary(UnaryOp::LogNot, Box::new(e)),
    }
}

fn assign(lhs: Expr, rhs: Expr, span: Span) -> Stmt {
    Stmt::Assign {
        lhs: vec![lhs],
        rhs,
        blocking: true,
        span,
    }
}

fn forget(place: Expr, span: Span) -> Stmt {
    let unknown = Expr {
        kind: ExprKind::Opaque(Vec::new()),
        ..place.clone()
    };
    assign(place, unknown, span)
}

fn constant(v: LogicVec, span: Span) -> Expr {
    Expr {
        width: v.width(),
        signed: v.is_signed(),
        kind: ExprKind::Const(v),
        span,
    }
}

pub(crate) fn set_flag(name: &str, value: bool, span: Span) -> Stmt {
    let value = constant(LogicVec::from_u64(1, u64::from(value), false), span);
    assign(flag(name, span), value, span)
}

/// `s`, skipped once one of `raised` is set.
pub(crate) fn guarded(s: Stmt, raised: &[String], span: Span) -> Stmt {
    let any = raised.iter().map(|f| flag(f, span)).reduce(|a, b| Expr {
        kind: ExprKind::Binary(BinaryOp::LogOr, Box::new(a), Box::new(b)),
        width: 1,
        signed: false,
        span,
    });
    match (any, s) {
        (_, Stmt::Null) => Stmt::Null,
        (None, s) => s,
        (Some(any), s) => Stmt::If {
            cond: not(any),
            then_branch: Box::new(s),
            else_branch: None,
            qualifier: Qualifier::None,
        },
    }
}

/// Whether the procedure around loop `s` uses `name` after it, or anywhere in
/// a loop around it, other than as the variable of another loop.
fn read_after(s: &SyntaxNode, name: &str) -> bool {
    use SyntaxKind::*;
    let body = s
        .ancestors()
        .find(|n| matches!(n.kind(), AlwaysConstruct | FunctionDecl | TaskDecl));
    let outer = s.ancestors().skip(1).filter(|a| is_loop(a.kind())).last();
    let around = outer.map(|l| l.text_range().start());
    let own = |n: &SyntaxNode| {
        n.ancestors().filter(|a| a.kind() == ForStmt).any(|f| {
            ast::children(&f, ForInit).any(|i| {
                let target = ast::exprs(&i).into_iter().next();
                target.is_some_and(|t| ast::path_segments(&t).last().is_some_and(|n| n == name))
            })
        })
    };
    body.is_some_and(|body| {
        body.descendants()
            .filter(|n| n.kind() == NameExpr)
            .filter(|n| {
                let at = n.text_range().start();
                at >= s.text_range().end()
                    || around.is_some_and(|a| a <= at) && !s.text_range().contains(at)
            })
            .any(|n| ast::path_segments(&n).last().is_some_and(|x| x == name) && !own(&n))
    })
}

fn is_assignment(k: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(k, AssignStmt | ProcAssignStmt | AssignExpr | IncDecExpr)
}

fn is_loop(k: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        k,
        ForStmt | ForeachStmt | WhileStmt | DoWhileStmt | RepeatStmt | ForeverStmt
    )
}

fn simple_name(e: &SyntaxNode) -> Option<String> {
    let mut path = match e.kind() {
        SyntaxKind::NameExpr => ast::path_segments(e),
        _ => return None,
    };
    let name = path.pop()?;
    path.is_empty().then_some(name)
}

/// The variables an assignment target names.
pub(crate) fn roots(target: &SyntaxNode) -> Vec<String> {
    use SyntaxKind::*;
    match target.kind() {
        NameExpr => simple_name(target).into_iter().collect(),
        ParenExpr | MemberExpr | SelectExpr => {
            ast::exprs(target).first().map(roots).unwrap_or_default()
        }
        _ => ast::exprs(target).iter().flat_map(roots).collect(),
    }
}

/// The variables that `s` and the statements in it assign or declare.
pub(crate) fn changed(s: &SyntaxNode) -> BTreeSet<String> {
    use SyntaxKind::*;
    let mut out = BTreeSet::new();
    for n in s.descendants() {
        match n.kind() {
            k if is_assignment(k) => {
                out.extend(ast::exprs(&n).first().map(roots).unwrap_or_default())
            }
            ForInit if ast::child(&n, DataType).is_none() => {
                out.extend(ast::exprs(&n).first().map(roots).unwrap_or_default())
            }
            ForInit | Declarator => out.extend(ast::name_of(&n)),
            ForeachVars => out.extend(n.children().skip(1).filter_map(|v| ast::name_text(&v))),
            _ => {}
        }
    }
    out
}

/// The increments and assignments inside the expressions of `e`, and whether
/// each is an increment that happens whenever `e` is evaluated. A statement
/// or loop step is not inside itself.
pub(crate) fn effects(e: &SyntaxNode) -> Vec<(SyntaxNode, bool)> {
    use SyntaxKind::*;
    let optional = |a: &SyntaxNode| match a.kind() {
        BinaryExpr => matches!(ast::operator(a), Some(AmpAmp | PipePipe | Arrow)),
        ConditionalExpr => true,
        _ => false,
    };
    e.descendants()
        .filter(|n| matches!(n.kind(), IncDecExpr | AssignExpr))
        .filter(|n| n.parent().is_none_or(|p| p.kind() != ExprStmt))
        .map(|n| {
            let inside = n.ancestors().skip(1).take_while(|a| ast::is_expr(a.kind()));
            let always = !inside.into_iter().any(|a| optional(&a));
            (n, always)
        })
        .collect()
}

/// `s` and the statements after it.
pub(crate) fn join(s: Stmt, mut after: Vec<Stmt>) -> Stmt {
    if after.is_empty() {
        return s;
    }
    after.insert(0, s);
    Stmt::Block(after)
}

fn names(e: &SyntaxNode) -> impl Iterator<Item = String> {
    e.descendants().filter_map(|n| simple_name(&n))
}

/// Whether `n` runs under an `if` or `case` inside `around`.
fn in_branch(n: &SyntaxNode, around: &SyntaxNode) -> bool {
    n.ancestors()
        .take_while(|a| a != around)
        .any(|a| matches!(a.kind(), SyntaxKind::IfStmt | SyntaxKind::CaseStmt))
}

impl Elab<'_> {
    /// Starts a loop or named block; its index in the targets.
    pub(crate) fn enter_jump(&mut self, block: Option<String>) -> usize {
        let n = self.jumps.count;
        self.jumps.count += 1;
        self.jumps.targets.push(JumpTarget {
            block,
            stop: format!("$stop{n}"),
            next: format!("$next{n}"),
            unroll: None,
        });
        self.jumps.targets.len() - 1
    }

    /// Ends a loop or named block; the flag that ends it when something in
    /// it sets that.
    pub(crate) fn leave_jump(&mut self) -> Option<String> {
        let target = self.jumps.targets.pop()?;
        let used = self.jumps.raised.contains(&target.stop);
        let own = |r: &String| *r == target.stop || *r == target.next;
        self.jumps.raised.retain(|r| !own(r));
        used.then_some(target.stop)
    }

    fn raise(&mut self, name: &str, span: Span) -> Stmt {
        if !self.jumps.raised.iter().any(|r| r == name) {
            self.jumps.raised.push(name.to_string());
        }
        set_flag(name, true, span)
    }

    /// `break` out of the innermost loop.
    pub(crate) fn lower_break(&mut self, span: Span) -> Stmt {
        match self.jumps.targets.iter().rposition(|t| t.block.is_none()) {
            Some(at) => self.stop(at, span),
            None => Stmt::Null,
        }
    }

    pub(crate) fn lower_continue(&mut self, span: Span) -> Stmt {
        let mut around = self.jumps.targets.iter().rev();
        match around.find(|t| t.block.is_none()) {
            Some(t) => {
                let next = t.next.clone();
                self.raise(&next, span)
            }
            None => Stmt::Null,
        }
    }

    /// `disable` of the enclosing block `name`; `None` when there is none.
    pub(crate) fn lower_disable(&mut self, name: &str, span: Span) -> Option<Stmt> {
        let is_block = |t: &JumpTarget| t.block.as_deref() == Some(name);
        let at = self.jumps.targets.iter().rposition(is_block)?;
        Some(self.stop(at, span))
    }

    /// Ends the target `at`.
    pub(crate) fn stop(&mut self, at: usize, span: Span) -> Stmt {
        self.end_loops(at);
        let stop = self.jumps.targets[at].stop.clone();
        self.raise(&stop, span)
    }

    /// Marks the loops from target `from` inwards that the statement being
    /// lowered leaves for certain.
    pub(crate) fn end_loops(&mut self, from: usize) {
        for at in from..self.jumps.targets.len() {
            let certain = self.certain(at);
            if let Some(u) = &mut self.jumps.targets[at].unroll {
                u.ended |= certain;
            }
        }
    }

    /// Whether the statement being lowered runs in every iteration of the
    /// loop `at` that the loop gets to.
    fn certain(&self, at: usize) -> bool {
        let inner = &self.jumps.targets[at..];
        let Some(u) = inner.first().and_then(|t| t.unroll.as_ref()) else {
            return false;
        };
        let skips = |(k, t): (usize, &JumpTarget)| {
            let raised = &self.jumps.raised;
            raised.contains(&t.next) || (k > 0 && raised.contains(&t.stop))
        };
        self.jumps.branches == u.branches && !inner.iter().enumerate().any(skips)
    }

    /// The branch an `if` in an unrolled loop takes, when its condition is
    /// constant and the loop's course depends on such branches.
    pub(crate) fn decided(&mut self, env: &Env, cond: &SyntaxNode) -> Option<bool> {
        let mut loops = self.jumps.targets.iter().filter_map(|t| t.unroll.as_ref());
        if !loops.any(|u| u.steered) {
            return None;
        }
        self.known_truth(env, cond)
    }

    fn known_truth(&mut self, env: &Env, e: &SyntaxNode) -> Option<bool> {
        self.truth_of(env, e, true)
    }

    /// The value of a condition when its constant operands decide it. With
    /// `ranges`, a comparison is also false when no values of the widths of
    /// its operands make it true; an x operand makes it false as well.
    fn truth_of(&mut self, env: &Env, e: &SyntaxNode, ranges: bool) -> Option<bool> {
        use SyntaxKind::*;
        let sub = ast::exprs(e);
        match (e.kind(), ast::operator(e)) {
            (ParenExpr, _) => self.truth_of(env, sub.first()?, ranges),
            (UnaryExpr, Some(Bang)) => Some(!self.truth_of(env, sub.first()?, false)?),
            (BinaryExpr, Some(op @ (AmpAmp | PipePipe))) => {
                let a = self.truth_of(env, sub.first()?, ranges);
                let b = self.truth_of(env, sub.get(1)?, ranges);
                let decides = op == PipePipe;
                match (a, b) {
                    (Some(x), _) | (_, Some(x)) if x == decides => Some(x),
                    (Some(_), Some(_)) => Some(!decides),
                    _ => None,
                }
            }
            _ => match self.try_const(env, e) {
                Some(v) => truth(&v),
                None if ranges => self.never_holds(env, e).then_some(false),
                None => None,
            },
        }
    }

    /// Whether a relation between two operands holds for no values they
    /// can have (LRM 11.4.4, 11.4.5).
    fn never_holds(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        use SyntaxKind::*;
        let sub = ast::exprs(e);
        let (Some(op), [a, b]) = (ast::operator(e), sub.as_slice()) else {
            return false;
        };
        if e.kind() != BinaryExpr || !matches!(op, Lt | Le | Gt | Ge | EqEq | BangEq) {
            return false;
        }
        let signed = self.shape(env, a).signed && self.shape(env, b).signed;
        let (Some((alo, ahi)), Some((blo, bhi))) =
            (self.range(env, a, signed), self.range(env, b, signed))
        else {
            return false;
        };
        match op {
            Lt => alo >= bhi,
            Le => alo > bhi,
            Gt => ahi <= blo,
            Ge => ahi < blo,
            EqEq => ahi < blo || bhi < alo,
            _ => alo == ahi && blo == bhi && alo == blo,
        }
    }

    /// The least and greatest value of an operand of a comparison, read as
    /// signed or not.
    fn range(&mut self, env: &Env, e: &SyntaxNode, signed: bool) -> Option<(i128, i128)> {
        use SyntaxKind::*;
        let shape = self.shape(env, e);
        if shape.width == 0 || shape.width > 64 {
            return None;
        }
        if let Some(Value::Logic(v)) = self.try_const(env, e) {
            let v = v.with_signed(signed && shape.signed);
            let n = match v.to_i64() {
                Some(n) => i128::from(n),
                None => i128::from(v.to_u64()?),
            };
            return Some((n, n));
        }
        let sub = ast::exprs(e);
        match (e.kind(), ast::operator(e)) {
            (ParenExpr, _) => return self.range(env, sub.first()?, signed),
            (BinaryExpr, Some(Shr)) if !shape.signed => {
                let k = self.try_const(env, sub.get(1)?)?.as_i64()?;
                let k = u32::try_from(k).ok()?.min(127);
                let (lo, hi) = self.range(env, sub.first()?, false)?;
                return Some((lo >> k, hi >> k));
            }
            _ => {}
        }
        let w = shape.width;
        Some(if signed && shape.signed {
            (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1)
        } else {
            (0, (1i128 << w) - 1)
        })
    }

    /// The target of the loop being unrolled that has `name` as a variable.
    fn loop_of(&self, env: &Env, name: &str) -> Option<usize> {
        let frame = env
            .locals
            .iter()
            .rposition(|f| f.names.contains_key(name))?;
        let holds = |t: &JumpTarget| t.unroll.as_ref().is_some_and(|u| u.frame == frame);
        self.jumps.targets.iter().position(holds)
    }

    /// Notes that the loop around the statement cannot tell the value of its
    /// variable `name`.
    pub(crate) fn lose(&mut self, env: &Env, name: &str) {
        let Some(at) = self.loop_of(env, name) else {
            return;
        };
        if let Some(u) = &mut self.jumps.targets[at].unroll {
            u.lost.get_or_insert_with(|| name.to_string());
        }
    }

    /// Carries out an assignment to a variable of a loop being unrolled;
    /// `None` when `x` assigns something else.
    pub(crate) fn assign_counter(
        &mut self,
        env: &mut Env,
        x: &SyntaxNode,
        span: Span,
    ) -> Option<Stmt> {
        if self.jumps.targets.iter().all(|t| t.unroll.is_none()) {
            return None;
        }
        let sub = ast::exprs(x);
        let target = sub.first()?;
        let assigned = roots(target);
        let at = assigned.iter().find_map(|n| self.loop_of(env, n))?;
        let blocking = x.kind() != SyntaxKind::ProcAssignStmt && !ast::has_token(x, SyntaxKind::Le);
        let mut value = None;
        if let (Some(name), true) = (simple_name(target), blocking && self.certain(at)) {
            if sub.iter().all(|e| self.is_const(env, e)) {
                self.assign_const(env, x);
                value = known_value(env, &name).map(|v| (name, v));
            }
        }
        let Some((name, value)) = value else {
            for n in &assigned {
                self.lose(env, n);
            }
            return Some(Stmt::Null);
        };
        let unroll = self.jumps.targets[at].unroll.as_ref()?;
        Some(match unroll.places.get(&name) {
            Some(place) => assign(place.clone(), constant(value, span), span),
            None => Stmt::Null,
        })
    }

    /// What evaluating `e` changes; unless `known`, the changed variables
    /// become unknown.
    pub(crate) fn lower_effects(
        &mut self,
        env: &mut Env,
        e: &SyntaxNode,
        known: bool,
        span: Span,
    ) -> Vec<Stmt> {
        self.statement_effects(env, e, known, true, span)
    }

    /// The effects of `e`; assignments in it only with `assigns`, as they
    /// may run before the statement while the rest runs after it.
    pub(crate) fn statement_effects(
        &mut self,
        env: &mut Env,
        e: &SyntaxNode,
        known: bool,
        assigns: bool,
        span: Span,
    ) -> Vec<Stmt> {
        let mut out = Vec::new();
        for (x, always) in effects(e) {
            if !assigns && x.kind() == SyntaxKind::AssignExpr {
                continue;
            }
            // An assignment's value does not depend on when it happens, so
            // it is exact before a condition too.
            if (known || x.kind() == SyntaxKind::AssignExpr) && always {
                out.push(self.lower_expr_stmt(env, &x, span));
                continue;
            }
            let Some(target) = ast::exprs(&x).into_iter().next() else {
                continue;
            };
            for name in roots(&target) {
                self.lose(env, &name);
            }
            for place in self.lower_lhs(env, &target, span) {
                out.push(forget(place, span));
            }
        }
        out
    }

    fn assign_const(&mut self, env: &mut Env, x: &SyntaxNode) {
        if x.kind() != SyntaxKind::AssignStmt {
            return self.step(env, x);
        }
        let sub = ast::exprs(x);
        let op = ast::tokens(x)
            .map(|t| t.kind())
            .find(|k| is_assign_op(*k))
            .unwrap_or(SyntaxKind::Eq);
        if let (Some(l), Some(r)) = (sub.first(), sub.get(1)) {
            self.assign_var(env, l, r, op);
        }
    }

    /// Lowers a loop to its iterations, one after the other, when their
    /// number is known; another loop keeps its body once.
    pub(crate) fn lower_loop(&mut self, env: &mut Env, s: &SyntaxNode, span: Span) -> Stmt {
        self.loop_exits.remove(s);
        let outermost = self.unroll_left.is_none();
        if outermost {
            self.unroll_left = Some(UNROLL_NODES);
        }
        let parts = Parts::of(s);
        let header = self.header(env, s, span);
        let mut counters = self.counters(env, s, &parts, &header, span);
        let raised = self.jumps.raised.clone();
        let mut entered = false;
        let result = loop {
            match self.unroll(env, s, &parts, &header, &counters, span, &mut entered) {
                Ok(iterations) => break Stmt::Block(iterations),
                Err(lost) => {
                    self.jumps.raised.clone_from(&raised);
                    let lost = lost.and_then(|n| counters.iter().position(|c| c.name == n));
                    match lost {
                        Some(i) => drop(counters.remove(i)),
                        None => break self.kept_loop(env, s, &parts, &header, entered, span),
                    }
                }
            }
        };
        if outermost {
            self.unroll_left = None;
        }
        result
    }

    /// The variables a `for` loop starts with.
    fn header(&mut self, env: &mut Env, s: &SyntaxNode, span: Span) -> Vec<Counter> {
        use SyntaxKind::*;
        let mut out: Vec<Counter> = Vec::new();
        let mut declared = None;
        env.locals.push(Frame::default());
        for init in ast::children(s, ForInit) {
            let sub = ast::exprs(&init);
            if let Some(dt) = ast::child(&init, DataType) {
                declared = Some(self.resolve_type(env, &dt));
            }
            let own = ast::child(&init, DataType).is_some();
            let target = if own { None } else { sub.first() };
            let name = match target {
                Some(t) => ast::path_segments(t).pop(),
                None => ast::name_of(&init),
            };
            let (Some(name), Some(x)) = (name, sub.get(usize::from(!own))) else {
                continue;
            };
            let mut place = None;
            let ty = match (&declared, target) {
                (Some(ty), _) => ty.clone(),
                (None, Some(t)) => {
                    self.lose(env, &name);
                    let local = matches!(self.resolve(env, t), Some(Res::Signal { id: None, .. }));
                    if local || read_after(s, &name) || self.used_by_calls(env, s, &name) {
                        place = self.lower_lhs(env, t, span).into_iter().next();
                    }
                    let ty = self.expr_ty(env, t);
                    ty.filter(|t| t.unpacked.is_empty())
                        .unwrap_or_else(Ty::integer)
                }
                (None, None) => Ty::integer(),
            };
            let value = self.eval_to(env, x, &ty);
            let ty = Rc::new(ty);
            if let Some(f) = env.locals.last_mut() {
                let (value, ty) = (value.clone(), Rc::clone(&ty));
                f.names.insert(name.clone(), Sym::Const { value, ty });
            }
            out.push(Counter {
                name,
                ty,
                value,
                place,
            });
        }
        env.locals.pop();
        out
    }

    /// The other variables that are constants in each iteration: those of
    /// the condition and the steps, and those the body changes in the same
    /// way every time.
    fn counters(
        &mut self,
        env: &Env,
        s: &SyntaxNode,
        parts: &Parts,
        header: &[Counter],
        span: Span,
    ) -> Vec<Counter> {
        let mut wanted: BTreeSet<String> = parts.cond.iter().flat_map(names).collect();
        wanted.extend(parts.steps.iter().flat_map(changed));
        let mut regular: BTreeMap<String, bool> = BTreeMap::new();
        let body = parts.body.iter();
        for n in body.flat_map(|b| b.descendants()) {
            let reused =
                n.kind() == SyntaxKind::ForInit && ast::child(&n, SyntaxKind::DataType).is_none();
            if !reused && !is_assignment(n.kind()) {
                continue;
            }
            let sub = ast::exprs(&n);
            let Some(target) = sub.first() else { continue };
            let own = simple_name(target);
            let known = |me: &mut Self, x: &SyntaxNode| {
                let name = simple_name(x);
                name.is_none() || name == own || me.is_const(env, x)
            };
            let same = own.is_some()
                && !reused
                && n.kind() != SyntaxKind::ProcAssignStmt
                && !ast::has_token(&n, SyntaxKind::Le)
                && !in_branch(&n, s)
                && sub[1..]
                    .iter()
                    .flat_map(|x| x.descendants())
                    .all(|x| known(self, &x));
            for r in roots(target) {
                *regular.entry(r).or_insert(true) &= same;
            }
        }
        wanted.extend(regular.into_iter().filter(|(_, same)| *same).map(|r| r.0));
        let mut out = Vec::new();
        for name in wanted {
            if header.iter().any(|c| c.name == name) {
                continue;
            }
            let Some(Sym::Signal { ty, id }) = self.lookup(env, &name) else {
                continue;
            };
            if !ty.unpacked.is_empty() || ty.is_real() {
                continue;
            }
            let Some(value) = self.value_before(env, s, &name, &ty) else {
                continue;
            };
            let place = Expr {
                kind: match id {
                    Some(signal) => ExprKind::Signal { signal, lsb: 0 },
                    None => ExprKind::Local(env.local_name(&name)),
                },
                width: total_width(&ty).max(1),
                signed: ty.signed,
                span,
            };
            out.push(Counter {
                name,
                ty: Rc::new(ty),
                value,
                place: Some(place),
            });
        }
        out
    }

    /// The value variable `name` has when control reaches `s`, when the last
    /// statement before it that assigns the variable gives it a constant.
    fn value_before(&mut self, env: &Env, s: &SyntaxNode, name: &str, ty: &Ty) -> Option<Value> {
        use SyntaxKind::*;
        let mut passed = BTreeSet::new();
        let mut at = s.clone();
        loop {
            let before = std::iter::successors(at.prev_sibling(), |n| n.prev_sibling());
            for n in before.filter(|n| !ast::is_expr(n.kind())) {
                let assigned = self.all_changed(env, &n);
                if !assigned.contains(name) {
                    passed.extend(assigned);
                    continue;
                }
                if is_loop(n.kind()) {
                    let exit = self.loop_exits.get(&n)?;
                    let value = exit.iter().find(|(x, _)| x == name)?.1.clone();
                    return flatten(&value).filter(LogicVec::is_known).map(|_| value);
                }
                let x = match n.kind() {
                    AssignStmt => Some(n),
                    ExprStmt => ast::exprs(&n).into_iter().next(),
                    DataDecl if ast::has_token(&n, KwStatic) => None,
                    DataDecl => ast::children(&n, Declarator)
                        .find(|d| ast::name_of(d).as_deref() == Some(name)),
                    _ => None,
                }?;
                let sub = ast::exprs(&x);
                let plain = match x.kind() {
                    Declarator => true,
                    AssignStmt | AssignExpr => {
                        ast::has_token(&x, Eq)
                            && sub.first().and_then(simple_name).as_deref() == Some(name)
                    }
                    _ => false,
                };
                let value = sub.last().filter(|_| plain && sub.len() <= 2)?;
                if names(value).any(|n| passed.contains(&n)) || !self.is_const(env, value) {
                    return None;
                }
                let value = self.eval_to(env, value, ty);
                return flatten(&value).filter(LogicVec::is_known).map(|_| value);
            }
            at = at.parent()?;
            match at.kind() {
                AlwaysConstruct | InitialConstruct | FinalConstruct | FunctionDecl | TaskDecl => {
                    return None
                }
                k if is_loop(k) => {
                    let assigned = changed(&at);
                    if assigned.contains(name) {
                        return None;
                    }
                    passed.extend(assigned);
                }
                _ => {}
            }
        }
    }

    /// The iterations of a loop, or the variable that keeps it from being
    /// unrolled, when there is one.
    #[allow(clippy::too_many_arguments)] // the state one attempt starts from
    fn unroll(
        &mut self,
        env: &mut Env,
        s: &SyntaxNode,
        parts: &Parts,
        header: &[Counter],
        counters: &[Counter],
        span: Span,
        entered: &mut bool,
    ) -> Result<Vec<Stmt>, Option<String>> {
        let mut frame = Frame::default();
        let mut places = BTreeMap::new();
        let mut out = Vec::new();
        for (i, c) in header.iter().chain(counters).enumerate() {
            let known = flatten(&c.value).filter(LogicVec::is_known).ok_or(None)?;
            if let Some(place) = &c.place {
                places.insert(c.name.clone(), place.clone());
                if i < header.len() {
                    out.push(assign(place.clone(), constant(known, span), span));
                }
            }
            let (value, ty) = (c.value.clone(), Rc::clone(&c.ty));
            frame.names.insert(c.name.clone(), Sym::Const { value, ty });
        }
        let before = self.jumps.raised.len();
        self.enter_jump(None);
        if let Some(t) = self.jumps.targets.last_mut() {
            t.unroll = Some(Unroll {
                frame: env.locals.len(),
                branches: self.jumps.branches,
                steered: steered(s, &frame),
                places,
                lost: None,
                ended: false,
            });
        }
        env.locals.push(frame);
        self.loop_exit = None;
        let done = self.iterations(env, s, parts, before, out, span, entered);
        env.locals.pop();
        match self.loop_exit.take() {
            Some(exit) if done.is_some() => drop(self.loop_exits.insert(s.clone(), exit)),
            _ => {}
        }
        let unroll = self.jumps.targets.last_mut().and_then(|t| t.unroll.take());
        let stop = self.leave_jump();
        let Some(mut out) = done else {
            return Err(unroll.and_then(|u| u.lost));
        };
        if let Some(stop) = stop {
            out.insert(0, set_flag(&stop, false, span));
        }
        Ok(out)
    }

    /// `out` with the iterations of the innermost loop after it; `None` when
    /// their number is not known or too large. `before` is how many flags
    /// were raised before the loop.
    #[allow(clippy::too_many_arguments)] // the state `unroll` sets up
    fn iterations(
        &mut self,
        env: &mut Env,
        s: &SyntaxNode,
        parts: &Parts,
        before: usize,
        mut out: Vec<Stmt>,
        span: Span,
        entered: &mut bool,
    ) -> Option<Vec<Stmt>> {
        use SyntaxKind::*;
        let at = self.jumps.targets.len().checked_sub(1)?;
        let next = self.jumps.targets[at].next.clone();
        let raised = |me: &Self| me.jumps.raised[before.min(me.jumps.raised.len())..].to_vec();
        let count = match (s.kind(), &parts.cond) {
            (RepeatStmt, Some(n)) => {
                let n = self.try_const(env, n)?.as_i64()?;
                u64::try_from(n).unwrap_or(0)
            }
            (RepeatStmt, None) => return None,
            _ => u64::MAX,
        };
        let indexes = match s.kind() {
            ForeachStmt => self.indexes(env, s)?,
            _ => Vec::new(),
        };
        let has_effects = parts.cond.iter().any(|c| !effects(c).is_empty());
        let deciding: BTreeSet<String> = parts.cond.iter().flat_map(names).collect();
        let mut last: Option<Vec<(String, Value)>> = None;
        // Statements before a run-time condition, the flags that skip it,
        // and the condition; `out` is what runs when it holds.
        let mut nested: Vec<(Vec<Stmt>, Vec<String>, Expr)> = Vec::new();
        for n in 0..=UNROLL_LIMIT {
            let go = match (s.kind(), &parts.cond) {
                (RepeatStmt, _) => Some(n < count),
                (ForeachStmt, _) => match index_values(&indexes, n) {
                    Some(values) => {
                        let frame = env.locals.last_mut()?;
                        for (i, value) in indexes.iter().zip(values) {
                            frame.names.insert(i.name.clone(), index_const(value));
                        }
                        Some(true)
                    }
                    None => Some(false),
                },
                (ForeverStmt, _) | (_, None) => Some(true),
                (DoWhileStmt, _) if n == 0 => Some(true),
                (_, Some(c)) => self.known_truth(env, c),
            };
            let evaluated = !(s.kind() == DoWhileStmt && n == 0);
            if let Some(cond) = parts.cond.as_ref().filter(|_| has_effects && evaluated) {
                if go.is_none() || s.kind() == RepeatStmt {
                    return None;
                }
                let stopped = raised(self);
                for e in self.lower_effects(env, cond, true, span) {
                    out.push(guarded(e, &stopped, span));
                }
            }
            if go == Some(false) {
                if nested.is_empty() && raised(self).is_empty() {
                    let frame = env.locals.last()?;
                    let exit = frame.names.iter().filter_map(|(n, sym)| match sym {
                        Sym::Const { value, .. } => Some((n.clone(), value.clone())),
                        _ => None,
                    });
                    self.loop_exit = Some(exit.collect());
                }
                return Some(unnest(nested, out, span));
            }
            if n == 0 {
                *entered = go.is_some();
            }
            if !matches!(s.kind(), RepeatStmt | ForeachStmt) {
                // Nothing that decides has changed, so this has no end.
                let now = env.locals.last().map(|f| consts(f, go, &deciding));
                if n > 0 && now == last {
                    return None;
                }
                last = now;
            }
            match self.unroll_left.as_mut() {
                Some(left) if n < UNROLL_LIMIT && *left >= parts.size => *left -= parts.size,
                _ => return None,
            }
            if go.is_none() {
                let cond = parts.cond.as_ref()?;
                if self.is_const(env, cond) || nested.len() >= NESTED_LIMIT {
                    return None;
                }
                let cond = self.lower_expr(env, cond, span);
                nested.push((std::mem::take(&mut out), raised(self), cond));
            }
            let stopped = raised(self);
            let mut body = match &parts.body {
                Some(b) => self.lower_stmt(env, b, span),
                None => Stmt::Null,
            };
            if self.jumps.raised.contains(&next) {
                self.jumps.raised.retain(|r| *r != next);
                body = Stmt::Block(vec![set_flag(&next, false, span), body]);
            }
            if !matches!(body, Stmt::Null) {
                out.push(guarded(body, &stopped, span));
            }
            let is_over = |me: &Self| {
                let u = me.jumps.targets[at].unroll.as_ref();
                u.is_some_and(|u| u.lost.is_some() || u.ended)
            };
            if !is_over(self) {
                let stopped = raised(self);
                for step in &parts.steps {
                    let step = self.lower_expr_stmt(env, step, span);
                    out.push(guarded(step, &stopped, span));
                }
            }
            if is_over(self) {
                let u = self.jumps.targets[at].unroll.as_ref()?;
                return u.lost.is_none().then(|| unnest(nested, out, span));
            }
        }
        None
    }

    /// The variables of a `foreach` loop with their dimensions, outermost
    /// first; `None` when the array has no fixed size.
    pub(crate) fn indexes(&mut self, env: &Env, s: &SyntaxNode) -> Option<Vec<Index>> {
        let vars = ast::child(s, SyntaxKind::ForeachVars)?;
        let ty = self.expr_ty(env, &vars.children().next()?)?;
        // The dimensions of other arrays are not all in the type.
        if ty.is_real() || ty.width() == 0 || ty.resizable {
            return None;
        }
        let mut dims = ty.unpacked.clone();
        dims.extend(&ty.packed);
        if ty.elem_width > 1 {
            dims.push((i64::from(ty.elem_width) - 1, 0));
        }
        let mut out = Vec::new();
        let mut dim = 0;
        for e in vars.children_with_tokens() {
            if e.kind() == SyntaxKind::Comma {
                dim += 1;
            }
            let Some(name) = e.as_node().filter(|n| n.kind() == SyntaxKind::Name) else {
                continue;
            };
            let &(left, right) = dims.get(dim)?;
            out.push(Index {
                name: ast::name_text(name)?,
                left,
                right,
            });
        }
        Some(out)
    }

    /// A loop whose iterations are not known: one run of its body, where the
    /// variables of the loop have no value.
    fn kept_loop(
        &mut self,
        env: &mut Env,
        s: &SyntaxNode,
        parts: &Parts,
        header: &[Counter],
        entered: bool,
        span: Span,
    ) -> Stmt {
        let mut frame = Frame::default();
        let mut unknown = |name: String, ty: Ty| {
            frame.names.insert(name, Sym::Signal { ty, id: None });
        };
        for c in header {
            unknown(c.name.clone(), Ty::clone(&c.ty));
        }
        if let Some(vars) = ast::child(s, SyntaxKind::ForeachVars) {
            for name in vars.children().skip(1).filter_map(|n| ast::name_text(&n)) {
                unknown(name, Ty::int());
            }
        }
        env.locals.push(frame);
        self.enter_jump(None);
        self.jumps.branches += 1;
        let mut run = Vec::new();
        if let Some(b) = &parts.body {
            run.push(self.lower_stmt(env, b, span));
        }
        for step in &parts.steps {
            run.push(self.lower_expr_stmt(env, step, span));
        }
        let cond = parts.cond.as_ref().map(|c| self.lower_expr(env, c, span));
        let changed = match &parts.cond {
            Some(c) => self.lower_effects(env, c, false, span),
            None => Vec::new(),
        };
        self.jumps.branches -= 1;
        let target = self.jumps.targets.last();
        let (stop, next) = target
            .map(|t| (t.stop.clone(), t.next.clone()))
            .unwrap_or_default();
        let used = |f: &&String| self.jumps.raised.contains(f);
        let clear = [&stop, &next].into_iter().filter(used);
        let mut body: Vec<Stmt> = clear.map(|f| set_flag(f, false, span)).collect();
        self.leave_jump();
        env.locals.pop();
        match cond {
            Some(c) if entered => {
                body.append(&mut run);
                body.push(assign(flag(&stop, span), not(c), span));
            }
            Some(cond) => body.push(Stmt::If {
                cond,
                then_branch: Box::new(Stmt::Block(run)),
                else_branch: None,
                qualifier: Qualifier::None,
            }),
            None => body.append(&mut run),
        }
        body.extend(changed);
        for place in header.iter().filter_map(|c| c.place.clone()) {
            body.push(forget(place, span));
        }
        Stmt::Loop {
            body: Box::new(Stmt::Block(body)),
            span,
        }
    }
}

fn unnest(
    nested: Vec<(Vec<Stmt>, Vec<String>, Expr)>,
    mut out: Vec<Stmt>,
    span: Span,
) -> Vec<Stmt> {
    for (before, stopped, cond) in nested.into_iter().rev() {
        let inner = std::mem::replace(&mut out, before);
        let inner = Stmt::If {
            cond,
            then_branch: Box::new(Stmt::Block(inner)),
            else_branch: None,
            qualifier: Qualifier::None,
        };
        out.push(guarded(inner, &stopped, span));
    }
    out
}

fn known_value(env: &Env, name: &str) -> Option<LogicVec> {
    let mut frames = env.locals.iter().rev();
    match frames.find_map(|f| f.names.get(name))? {
        Sym::Const { value, .. } => flatten(value).filter(LogicVec::is_known),
        _ => None,
    }
}

pub(crate) fn index_const(value: i64) -> Sym {
    Sym::Const {
        value: Value::Logic(LogicVec::from_i64(32, value, true)),
        ty: Rc::new(Ty::int()),
    }
}

/// The constants whose change lets a loop end: all of them when its
/// condition is constant, else those `deciding` names.
fn consts(f: &Frame, go: Option<bool>, deciding: &BTreeSet<String>) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = f
        .names
        .iter()
        .filter(|(n, _)| go.is_some() || deciding.contains(*n))
        .filter_map(|(n, s)| match s {
            Sym::Const { value, .. } => Some((n.clone(), value.clone())),
            _ => None,
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Whether loop `s` has jumps, or changes a variable of `frame` in a branch.
fn steered(s: &SyntaxNode, frame: &Frame) -> bool {
    use SyntaxKind::*;
    s.descendants().any(|n| match n.kind() {
        BreakStmt | ContinueStmt | DisableStmt | ReturnStmt => true,
        k if is_assignment(k) && in_branch(&n, s) => ast::exprs(&n)
            .first()
            .map(roots)
            .unwrap_or_default()
            .iter()
            .any(|r| frame.names.contains_key(r)),
        _ => false,
    })
}
