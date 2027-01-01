// SPDX-License-Identifier: Apache-2.0
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use verilox_const::LogicVec;
use verilox_diag::Code;
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::check::Res;
use crate::elab::{truth, Elab};
use crate::eval::{is_assign_op, Shape};
use crate::ir::{BinaryOp, Expr, ExprKind, Qualifier, SignalId, Stmt, UnaryOp};
use crate::lower::{flatten, total_width};
use crate::scope::{Env, Frame, Sym};
use crate::ty::{dim_size, Ty, Value};
use crate::Direction;

/// Like `UNROLL_NODES`, lower for a fuzzer, which reaches it often.
const UNROLL_LIMIT: u64 = if cfg!(fuzzing) { 1 << 8 } else { 1 << 12 };
/// Iterations that start only under a run-time condition, each nested in the
/// one before.
const NESTED_LIMIT: usize = 256;
/// Syntax nodes the procedural loops of one instance may lower in total
/// while unrolling, each iteration counting its whole loop, so nested loops,
/// long bodies and generate copies do not multiply `UNROLL_LIMIT`.
pub(crate) const UNROLL_NODES: usize = if cfg!(fuzzing) { 1 << 14 } else { 1 << 18 };

/// Loops of `initial` blocks that only set values may run this often, as each
/// word of a memory takes a round, while the design has nodes left for them.
const INITIAL_LIMIT: u64 = UNROLL_LIMIT << 4;
pub(crate) const INITIAL_NODES: usize = UNROLL_NODES << 4;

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
    /// Flags that something in it may have set.
    raised: BTreeSet<String>,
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
    /// Where it starts, when only a signal tells.
    entry: Option<Entry>,
    marks: Marks,
}

/// A loop that starts at a run-time value of its variable. Its rounds go
/// through all values the variable can start with, and each runs once the
/// start is reached.
#[derive(Clone)]
struct Entry {
    name: String,
    /// The value the variable starts with.
    start: Expr,
    /// Whether the variable counts up.
    up: bool,
    /// The last value it can start with, and how many rounds come before it.
    last: i64,
    ahead: u64,
}

/// What lowering an iteration finds out about its loop.
#[derive(Clone, Default)]
struct Marks {
    /// A variable that got a value that is not constant.
    lost: Option<String>,
    /// The statements lowered last leave the loop on every path.
    ended: bool,
    /// Only a run-time condition tells whether the iteration takes place.
    open: bool,
    /// Also the one before it, or a `return`, may keep it from running.
    doubtful: bool,
}

/// A variable that is a constant in each iteration of a loop.
struct Counter {
    name: String,
    ty: Rc<Ty>,
    /// `None` when it is known only at run time.
    value: Option<Value>,
    start: Option<Start>,
    place: Option<Expr>,
}

/// A value known only at run time that a loop variable starts with.
struct Start {
    value: Expr,
    /// The same before it gets the type of the variable, when that is exact.
    own: Expr,
    /// The least and the greatest value it can be.
    range: Option<(i64, i64)>,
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

pub(crate) fn not(e: Expr) -> Expr {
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

pub(crate) fn forget(place: Expr, span: Span) -> Stmt {
    let unknown = Expr {
        kind: ExprKind::Opaque(Vec::new()),
        ..place.clone()
    };
    assign(place, unknown, span)
}

pub(crate) fn constant(v: LogicVec, span: Span) -> Expr {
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
        (Some(any), s) => guarded_by(not(any), s),
    }
}

fn guarded_by(cond: Expr, s: Stmt) -> Stmt {
    match s {
        Stmt::Null => Stmt::Null,
        s => Stmt::If {
            cond,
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
    let body = s.ancestors().find(is_procedure);
    let outer = s.ancestors().skip(1).filter(|a| is_loop(a.kind())).last();
    let around = outer.map(|l| l.text_range().start());
    let own = |n: &SyntaxNode| {
        n.ancestors().filter(|a| a.kind() == ForStmt).any(|f| {
            ast::children(&f, ForInit).any(|i| ast::for_init_name(&i).is_some_and(|n| n == name))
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

pub(crate) fn is_loop(k: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        k,
        ForStmt | ForeachStmt | WhileStmt | DoWhileStmt | RepeatStmt | ForeverStmt
    )
}

/// Whether the block or loop `s` declares the variable `name`, which hides
/// one from outside in all of it (LRM 9.3.4, 12.7.1, 12.7.3).
fn declares(s: &SyntaxNode, name: &str) -> bool {
    use SyntaxKind::*;
    let is_name = |n: &SyntaxNode| ast::name_of(n).as_deref() == Some(name);
    match s.kind() {
        SeqBlock | ParBlock => s
            .children()
            .take_while(|c| {
                matches!(
                    c.kind(),
                    Name | Attribute | DataDecl | ParamDecl | TypedefDecl | ImportDecl | LetDecl
                )
            })
            .any(|c| c.kind() == DataDecl && ast::children(&c, Declarator).any(|d| is_name(&d))),
        ForStmt => ast::children(s, ForInit).any(|i| is_name(&i)),
        ForeachStmt => {
            let vars = ast::children(s, ForeachVars).flat_map(|v| v.children().skip(1));
            vars.into_iter()
                .any(|v| ast::name_text(&v).as_deref() == Some(name))
        }
        _ => false,
    }
}

/// Whether `name` at `n` in `s` is a variable that `s` or a block or loop in
/// it declares.
pub(crate) fn is_inner(n: &SyntaxNode, s: &SyntaxNode, name: &str) -> bool {
    for around in n.ancestors() {
        if declares(&around, name) {
            return true;
        }
        if around == *s {
            break;
        }
    }
    false
}

fn is_procedure(n: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    matches!(
        n.kind(),
        AlwaysConstruct | InitialConstruct | FinalConstruct | FunctionDecl | TaskDecl
    )
}

/// Whether `name` in the scope `n` is another variable than outside it, or
/// the variable of the loop `n`.
fn hides(n: &SyntaxNode, name: &str) -> bool {
    use SyntaxKind::*;
    let named = |x: &SyntaxNode| ast::name_of(x).as_deref() == Some(name);
    let any = |x: &SyntaxNode, k: SyntaxKind| ast::children(x, k).any(|d| named(&d));
    match n.kind() {
        ForStmt => {
            ast::children(n, ForInit).any(|i| ast::for_init_name(&i).is_some_and(|x| x == name))
        }
        LoopGenerate => any(n, GenvarInit),
        ForeachStmt => declares(n, name),
        SeqBlock | ParBlock | FunctionDecl | TaskDecl | GenerateBlock => {
            n.children().any(|c| match c.kind() {
                DataDecl | PortDecl => any(&c, Declarator),
                TfPortList => any(&c, TfPort),
                _ => false,
            })
        }
        _ => false,
    }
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
        ParenExpr | MemberExpr | SelectExpr => ast::first_expr(target)
            .as_ref()
            .map(roots)
            .unwrap_or_default(),
        _ => ast::exprs(target).flat_map(|x| roots(&x)).collect(),
    }
}

/// The variables that `s` declares when it is a declaration.
pub(crate) fn declared(s: &SyntaxNode) -> impl Iterator<Item = String> {
    let decl = Some(s).filter(|s| s.kind() == SyntaxKind::DataDecl);
    let names = decl.map(|s| ast::children(s, SyntaxKind::Declarator));
    names.into_iter().flatten().filter_map(|d| ast::name_of(&d))
}

/// The variables from outside `s` that `s` and the statements in it assign,
/// or those the declaration `s` declares.
pub(crate) fn changed(s: &SyntaxNode) -> BTreeSet<String> {
    use SyntaxKind::*;
    let assigns = |n: &SyntaxNode| match n.kind() {
        ForInit => ast::name_of(n).is_none(),
        k => is_assignment(k),
    };
    let mut out: BTreeSet<String> = declared(s).collect();
    for n in s.descendants().filter(assigns) {
        let targets = ast::first_expr(&n).as_ref().map(roots).unwrap_or_default();
        out.extend(targets.into_iter().filter(|name| !is_inner(&n, s, name)));
    }
    out
}

/// The increments and assignments inside the expressions of `e`, inner ones
/// first, and whether each happens whenever `e` is evaluated. A statement or
/// loop step is not inside itself.
pub(crate) fn effects(e: &SyntaxNode) -> Vec<(SyntaxNode, bool)> {
    use SyntaxKind::*;
    let optional = |a: &SyntaxNode| match a.kind() {
        BinaryExpr => matches!(ast::operator(a), Some(AmpAmp | PipePipe | Arrow)),
        ConditionalExpr => true,
        _ => false,
    };
    let is_effect = |k| matches!(k, IncDecExpr | AssignExpr);
    if !ast::contains(e, is_effect) {
        return Vec::new();
    }
    let mut found: Vec<SyntaxNode> = e
        .descendants()
        .filter(|n| is_effect(n.kind()))
        .filter(|n| n.parent().is_none_or(|p| p.kind() != ExprStmt))
        .collect();
    found.sort_by_key(|n| n.text_range().end());
    found
        .into_iter()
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

/// What `x` adds to variable `name` or takes from it, none for `name++`;
/// `None` when `x` does not just do that.
fn amount(x: &SyntaxNode, name: &str) -> Option<Option<SyntaxNode>> {
    use SyntaxKind::*;
    let is_own = |e: &SyntaxNode| simple_name(e).as_deref() == Some(name);
    let sub: Vec<SyntaxNode> = ast::exprs(x).collect();
    if !sub.first().is_some_and(is_own) {
        return None;
    }
    if x.kind() == IncDecExpr {
        return Some(None);
    }
    let op = ast::token_kinds(x).find(|k| is_assign_op(*k))?;
    match (op, sub.as_slice()) {
        (PlusEq | MinusEq, [_, by]) => Some(Some(by.clone())),
        (Eq, [_, sum]) if sum.kind() == BinaryExpr => {
            let sides: Vec<SyntaxNode> = ast::exprs(sum).collect();
            match (ast::operator(sum)?, sides.as_slice()) {
                (Plus | Minus, [a, by]) if is_own(a) => Some(Some(by.clone())),
                (Plus, [by, a]) if is_own(a) => Some(Some(by.clone())),
                _ => None,
            }
        }
        _ => None,
    }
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

impl Jumps {
    /// The names of the blocks around the statement, outermost first.
    pub fn blocks(&self) -> impl Iterator<Item = String> + '_ {
        self.targets.iter().filter_map(|t| t.block.clone())
    }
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
            raised: BTreeSet::new(),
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
        for t in &mut self.jumps.targets {
            t.raised.insert(name.to_string());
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
                u.marks.ended |= certain;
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
            let open = t.unroll.as_ref().is_some_and(|u| u.marks.open);
            raised.contains(&t.next) || (k > 0 && (open || raised.contains(&t.stop)))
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

    pub(crate) fn known_truth(&mut self, env: &Env, e: &SyntaxNode) -> Option<bool> {
        self.truth_of(env, e, true)
    }

    /// The value of a condition when its constant operands decide it. With
    /// `ranges`, a comparison is also false when no values of the widths of
    /// its operands make it true; an x operand makes it false as well.
    fn truth_of(&mut self, env: &Env, e: &SyntaxNode, ranges: bool) -> Option<bool> {
        use SyntaxKind::*;
        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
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
            // `&` with an operand that is 0 has no bit set.
            (BinaryExpr, Some(Amp)) if !self.is_const(env, e) => {
                let zero = |x: &SyntaxNode| self.truth_of(env, x, false) == Some(false);
                sub.iter().any(zero).then_some(false)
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
        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
        let (Some(op), [a, b]) = (ast::operator(e), sub.as_slice()) else {
            return false;
        };
        if e.kind() != BinaryExpr || !matches!(op, Lt | Le | Gt | Ge | EqEq | BangEq) {
            return false;
        }
        let (x, y) = (self.shape(env, a), self.shape(env, b));
        let shape = Shape {
            width: x.width.max(y.width),
            signed: x.signed && y.signed,
        };
        let (Some((alo, ahi)), Some((blo, bhi))) =
            (self.range(env, a, shape), self.range(env, b, shape))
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

    /// The least and greatest value of an operand of a comparison, whose own
    /// operators are evaluated at the shape `at` of both (LRM 11.6.1).
    fn range(&mut self, env: &Env, e: &SyntaxNode, at: Shape) -> Option<(i128, i128)> {
        use SyntaxKind::*;
        if at.width == 0 || at.width > 64 {
            return None;
        }
        if self.is_const(env, e) {
            let Value::Logic(_) = self.eval_self(env, e) else {
                return None;
            };
            let v = self.eval_at(env, e, at).with_signed(at.signed);
            let n = match v.to_i64() {
                Some(n) => i128::from(n),
                None => i128::from(v.to_u64()?),
            };
            return Some((n, n));
        }
        if let Some((x, env, None)) = self.let_expansion(env, e) {
            return self.range(&env, &x, at);
        }
        let all = limits(at);
        let fits = |lo: Option<i128>, hi: Option<i128>| match (lo, hi) {
            (Some(lo), Some(hi)) if lo >= all.0 && hi <= all.1 => Some((lo, hi)),
            _ => Some(all),
        };
        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
        match (e.kind(), ast::operator(e)) {
            (ParenExpr, _) | (UnaryExpr, Some(Plus)) => self.range(env, sub.first()?, at),
            (UnaryExpr, Some(Minus | Tilde)) => Some(all),
            (ConditionalExpr, _) => {
                let (a, b) = (
                    self.range(env, sub.get(1)?, at)?,
                    self.range(env, sub.get(2)?, at)?,
                );
                Some((a.0.min(b.0), a.1.max(b.1)))
            }
            (BinaryExpr, Some(op @ (Shl | Shr))) => {
                let (lo, hi) = self.range(env, sub.first()?, at)?;
                let by = self.try_const(env, sub.get(1)?).and_then(|v| v.as_i64());
                match by.and_then(|k| u32::try_from(k).ok()) {
                    Some(k) if lo >= 0 && op == Shr => Some((lo >> k.min(127), hi >> k.min(127))),
                    Some(k) if lo >= 0 && k < 64 => {
                        fits(lo.checked_mul(1 << k), hi.checked_mul(1 << k))
                    }
                    _ => Some(all),
                }
            }
            (
                BinaryExpr,
                Some(op @ (Plus | Minus | Star | Slash | Percent | Amp | Pipe | Caret)),
            ) => {
                let ((alo, ahi), (blo, bhi)) = (
                    self.range(env, sub.first()?, at)?,
                    self.range(env, sub.get(1)?, at)?,
                );
                match op {
                    Plus => fits(alo.checked_add(blo), ahi.checked_add(bhi)),
                    Minus => fits(alo.checked_sub(bhi), ahi.checked_sub(blo)),
                    _ if alo < 0 || blo < 0 => Some(all),
                    Star => fits(alo.checked_mul(blo), ahi.checked_mul(bhi)),
                    Slash => Some((0, ahi)),
                    Percent => Some((0, ahi.min((bhi - 1).max(0)))),
                    Amp => Some((0, ahi.min(bhi))),
                    _ => Some((0, (1 << (128 - ahi.max(bhi).leading_zeros())) - 1)),
                }
            }
            (BinaryExpr, Some(StarStar | AShl | AShr | TildeCaret | CaretTilde)) => Some(all),
            _ => {
                let own = self.shape(env, e);
                let signed = at.signed && own.signed;
                (own.width > 0).then(|| limits(Shape { signed, ..own }))
            }
        }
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
            u.marks.lost.get_or_insert_with(|| name.to_string());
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
        let sub: Vec<SyntaxNode> = ast::exprs(x).collect();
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
            if !always && self.inlining.repeated == 0 {
                continue;
            }
            // An assignment's value does not depend on when it happens, so
            // it is exact before a condition too.
            if (known || x.kind() == SyntaxKind::AssignExpr) && always {
                out.push(self.lower_expr_stmt(env, &x, span));
                continue;
            }
            if known {
                let message = "change in an operand that may not be evaluated is not followed, \
                               the value of the variable is unknown";
                self.diag(Code::Unfollowed, Some(span), message);
            }
            let Some(target) = ast::first_expr(&x) else {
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
        let sub: Vec<SyntaxNode> = ast::exprs(x).collect();
        let op = ast::token_kinds(x)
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
        let around = self.loops_around(env);
        let mut entered = false;
        let result = loop {
            match self.unroll(env, s, &parts, &header, &counters, span, &mut entered) {
                Ok(iterations) => {
                    break Stmt::Block(match is_initial(s) {
                        true => join_constants(iterations),
                        false => iterations,
                    })
                }
                Err(lost) => {
                    self.jumps.raised.clone_from(&raised);
                    self.restore_loops(env, &around);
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

    /// The constants of the loops being unrolled and what is known of them,
    /// which a failed attempt to unroll a loop in them may have changed.
    fn loops_around(&self, env: &Env) -> Vec<(usize, Option<Frame>, Marks)> {
        let targets = self.jumps.targets.iter().enumerate();
        let unrolls = targets.filter_map(|(at, t)| Some((at, t.unroll.as_ref()?)));
        unrolls
            .map(|(at, u)| (at, env.locals.get(u.frame).cloned(), u.marks.clone()))
            .collect()
    }

    fn restore_loops(&mut self, env: &mut Env, around: &[(usize, Option<Frame>, Marks)]) {
        for (at, frame, marks) in around {
            let Some(u) = self
                .jumps
                .targets
                .get_mut(*at)
                .and_then(|t| t.unroll.as_mut())
            else {
                continue;
            };
            u.marks.clone_from(marks);
            if let (Some(to), Some(frame)) = (env.locals.get_mut(u.frame), frame) {
                to.clone_from(frame);
            }
        }
    }

    /// Whether something outside the procedure around loop `s` sees the value
    /// the loop leaves in the variable `name`. Another procedure that assigns
    /// the variable sees its own.
    fn read_elsewhere(&mut self, env: &Env, s: &SyntaxNode, name: &str) -> bool {
        let ports = self.current().map(|i| &self.instances[i].ports);
        let is_output = |p: &crate::Port| p.name == name && p.direction != Direction::In;
        if ports.is_some_and(|p| p.iter().any(is_output)) {
            return true;
        }
        let Some(own) = s.ancestors().find(is_procedure) else {
            return false;
        };
        let is_called = matches!(own.kind(), SyntaxKind::FunctionDecl | SyntaxKind::TaskDecl);
        for item in self.readers(&own, name).iter().filter(|i| **i != own) {
            let by_call = self.changed_by_calls(env, item).contains(name);
            if (is_called || !by_call) && (by_call || !changed(item).contains(name)) {
                return true;
            }
        }
        false
    }

    /// The procedures, and the names outside of them, that read `name` in the
    /// module of procedure `own`.
    fn readers(&mut self, own: &SyntaxNode, name: &str) -> Rc<Vec<SyntaxNode>> {
        use SyntaxKind::*;
        let is_module = |n: &SyntaxNode| matches!(n.kind(), ModuleDecl | InterfaceDecl);
        let Some(module) = own.ancestors().find(is_module) else {
            return Rc::default();
        };
        let key = (module, name.to_string());
        if let Some(found) = self.loop_readers.get(&key) {
            return Rc::clone(found);
        }
        let mut out: Vec<SyntaxNode> = Vec::new();
        for n in key.0.descendants().filter(|n| n.kind() == NameExpr) {
            let mut around = n.ancestors().take_while(|a| *a != key.0);
            if !ast::segments(&n).eq([name]) || around.any(|a| hides(&a, name)) {
                continue;
            }
            let item = n.ancestors().find(is_procedure).unwrap_or(n);
            if out.last() != Some(&item) {
                out.push(item);
            }
        }
        let out = Rc::new(out);
        self.loop_readers.insert(key, Rc::clone(&out));
        out
    }

    /// `env` with the constants that the variables in `x` have before loop
    /// `s`, except those its header starts with.
    fn before_loop(
        &mut self,
        env: &Env,
        s: &SyntaxNode,
        x: &SyntaxNode,
        header: &[Counter],
    ) -> Env {
        let mut frame = Frame::default();
        for name in names(x).filter(|n| header.iter().all(|c| c.name != *n)) {
            let Some(Sym::Signal { ty, .. }) = self.lookup(env, &name) else {
                continue;
            };
            if !ty.unpacked.is_empty() || ty.is_real() {
                continue;
            }
            if let Some(value) = self.value_before(env, s, &name, &ty) {
                frame.names.insert(name, Sym::constant(value, ty));
            }
        }
        let mut env = env.clone();
        env.locals.push(frame);
        env
    }

    /// The values a variable of type `ty` can get from `x`, when they are few.
    fn start_range(&mut self, env: &Env, x: &SyntaxNode, ty: &Ty) -> Option<(i64, i64)> {
        let (own, width) = (self.shape(env, x), total_width(ty));
        let signed = own.signed;
        let width = own.width.max(width);
        let (lo, hi) = self.range(env, x, Shape { width, signed })?;
        let all = limits(Shape {
            width: total_width(ty).max(1),
            signed: ty.signed,
        });
        let few = hi - lo < NESTED_LIMIT as i128;
        if !few || lo < all.0 || hi > all.1 {
            return None;
        }
        Some((i64::try_from(lo).ok()?, i64::try_from(hi).ok()?))
    }

    /// How to go through the rounds of a loop whose variable starts at a
    /// run-time value, when its steps count up or down by one; `env` has the
    /// loop's constants, which then start with the first round.
    fn entry(&mut self, env: &mut Env, steps: &[SyntaxNode], c: &Counter) -> Option<Entry> {
        let Start { own, range, .. } = c.start.as_ref()?;
        let (lo, hi) = (*range)?;
        // Another variable would count the rounds before the start too.
        let mut changed = steps.iter().map(|x| self.all_changed(env, x));
        if changed.any(|names| names.iter().any(|n| *n != c.name)) {
            return None;
        }
        let width = total_width(&c.ty).max(1);
        let is = |at: i64| {
            let value = LogicVec::from_i64(width, at, c.ty.signed);
            Sym::constant(Value::Logic(value), Rc::clone(&c.ty))
        };
        env.locals.last_mut()?.names.insert(c.name.clone(), is(lo));
        let mut after = env.clone();
        for step in steps {
            self.step(&mut after, step);
        }
        let up = match known_value(&after, &c.name)?.to_i64()?.checked_sub(lo)? {
            1 => true,
            -1 => false,
            _ => return None,
        };
        if !up {
            env.locals.last_mut()?.names.insert(c.name.clone(), is(hi));
        }
        self.jumps.count += 1;
        Some(Entry {
            name: c.name.clone(),
            start: Expr {
                kind: ExprKind::Local(format!("$start{}", self.jumps.count)),
                ..own.clone()
            },
            up,
            last: if up { hi } else { lo },
            ahead: hi.abs_diff(lo),
        })
    }

    /// Whether the loop has started, when that is not certain in round `n`.
    fn started(&self, at: usize, n: u64, span: Span) -> Option<Expr> {
        let e = self.jumps.targets[at].unroll.as_ref()?.entry.as_ref()?;
        let left = i64::try_from(e.ahead.checked_sub(n)?).ok()?;
        let (op, now) = match e.up {
            true => (BinaryOp::Le, e.last - left),
            false => (BinaryOp::Ge, e.last + left),
        };
        let now = LogicVec::from_i64(e.start.width, now, e.start.signed);
        let now = constant(now, span);
        (left > 0).then(|| Expr {
            kind: ExprKind::Binary(op, Box::new(e.start.clone()), Box::new(now)),
            width: 1,
            signed: false,
            span,
        })
    }

    /// Whether condition `cond` of the loop `at` is false for all values it
    /// can still start with.
    fn stays_false(&mut self, env: &Env, at: usize, cond: &SyntaxNode) -> bool {
        let unroll = self.jumps.targets[at].unroll.as_ref();
        let Some(e) = unroll.and_then(|u| u.entry.clone()) else {
            return true;
        };
        let mut env = env.clone();
        let Some(now) = known_value(&env, &e.name) else {
            return false;
        };
        let Some(from) = now.to_i64() else {
            return false;
        };
        (from.min(e.last)..=from.max(e.last)).all(|v| {
            let v = LogicVec::from_i64(now.width(), v, now.is_signed());
            set_value(&mut env, &e.name, v);
            self.known_truth(&env, cond) == Some(false)
        })
    }

    /// The variables a `for` loop starts with.
    fn header(&mut self, env: &mut Env, s: &SyntaxNode, span: Span) -> Vec<Counter> {
        use SyntaxKind::*;
        let mut out: Vec<Counter> = Vec::new();
        env.locals.push(Frame::default());
        for init in ast::children(s, ForInit) {
            let sub: Vec<SyntaxNode> = ast::exprs(&init).collect();
            let declared = ast::for_init_type(&init).map(|dt| self.resolve_type(env, &dt));
            let target = sub.first().filter(|_| declared.is_none());
            let name = ast::for_init_name(&init);
            let (Some(name), Some(x)) = (name, sub.get(usize::from(target.is_some()))) else {
                continue;
            };
            let mut place = None;
            let ty = match (declared, target) {
                (Some(ty), _) => ty,
                (None, Some(t)) => {
                    self.constant_target(env, t);
                    self.lose(env, &name);
                    let local = matches!(self.resolve(env, t), Some(Res::Signal { id: None, .. }));
                    if local
                        || read_after(s, &name)
                        || self.used_by_calls(env, s, &name)
                        || self.read_elsewhere(env, s, &name)
                    {
                        place = self.lower_lhs(env, t, span).into_iter().next();
                    }
                    let ty = self.expr_ty(env, t);
                    ty.filter(|t| t.unpacked.is_empty())
                        .unwrap_or_else(Ty::integer)
                }
                (None, None) => Ty::integer(),
            };
            let before = match self.is_const(env, x) {
                true => None,
                false => Some(self.before_loop(env, s, x, &out)),
            };
            let at = before.as_ref().unwrap_or(env);
            let value = self.is_const(at, x).then(|| self.eval_to(at, x, &ty));
            let start = match value {
                Some(_) => None,
                None => {
                    let value = self.lower_to(env, x, &ty, span);
                    let own = match x.kind() {
                        NameExpr | SelectExpr | MemberExpr => self.lower_expr(env, x, span),
                        _ => value.clone(),
                    };
                    let range = self.start_range(at, x, &ty);
                    Some(Start { value, own, range })
                }
            };
            let ty = Rc::new(ty);
            if let Some(f) = env.locals.last_mut() {
                let sym = match value.clone() {
                    Some(value) => Sym::constant(value, Rc::clone(&ty)),
                    None => Sym::Signal {
                        ty: ty.clone(),
                        id: None,
                    },
                };
                f.names.insert(name.clone(), sym);
            }
            out.push(Counter {
                name,
                ty,
                value,
                start,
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
        wanted.extend(parts.steps.iter().flat_map(names));
        let mut regular: BTreeMap<String, bool> = BTreeMap::new();
        let body = parts.body.iter();
        for n in body.flat_map(|b| b.descendants()) {
            let reused = n.kind() == SyntaxKind::ForInit && ast::name_of(&n).is_none();
            if !reused && !is_assignment(n.kind()) {
                continue;
            }
            let sub: Vec<SyntaxNode> = ast::exprs(&n).collect();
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
                ty,
                value: Some(value),
                start: None,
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
                    ExprStmt => ast::first_expr(&n),
                    DataDecl if ast::has_token(&n, KwStatic) => None,
                    DataDecl => ast::children(&n, Declarator)
                        .find(|d| ast::name_of(d).as_deref() == Some(name)),
                    _ => None,
                }?;
                let sub: Vec<SyntaxNode> = ast::exprs(&x).collect();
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
                    let assigned = self.all_changed(env, &at);
                    if assigned.contains(name) || declares(&at, name) {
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
            if let Some(place) = &c.place {
                places.insert(c.name.clone(), place.clone());
            }
            let Some(value) = c.value.clone() else {
                continue;
            };
            let known = flatten(&value).filter(LogicVec::is_known).ok_or(None)?;
            if let (Some(place), true) = (&c.place, i < header.len()) {
                out.push(assign(place.clone(), constant(known, span), span));
            }
            let sym = Sym::constant(value, Rc::clone(&c.ty));
            frame.names.insert(c.name.clone(), sym);
        }
        env.locals.push(frame);
        let mut late = header.iter().filter(|c| c.value.is_none());
        let entry = match (late.next(), late.next()) {
            (None, _) => Some(None),
            (Some(c), None) => self.entry(env, &parts.steps, c).map(Some),
            _ => None,
        };
        let frame = env.locals.pop().unwrap_or_default();
        let entry = entry.ok_or(None)?;
        if let (Some(e), Some(c)) = (&entry, header.iter().find(|c| c.value.is_none())) {
            let start = c.start.as_ref();
            out.extend(start.map(|s| assign(e.start.clone(), s.own.clone(), span)));
            let places = c.place.iter().zip(start);
            out.extend(places.map(|(p, s)| assign(p.clone(), s.value.clone(), span)));
        }
        self.enter_jump(None);
        if let Some(t) = self.jumps.targets.last_mut() {
            t.unroll = Some(Unroll {
                frame: env.locals.len(),
                branches: self.jumps.branches,
                steered: steered(s, &frame),
                places,
                entry,
                marks: Marks::default(),
            });
        }
        env.locals.push(frame);
        self.loop_exit = None;
        let done = self.iterations(env, s, parts, out, span, entered);
        env.locals.pop();
        match self.loop_exit.take() {
            Some(exit) if done.is_some() => drop(self.loop_exits.insert(s.clone(), exit)),
            _ => {}
        }
        let unroll = self.jumps.targets.last_mut().and_then(|t| t.unroll.take());
        let stop = self.leave_jump();
        let Some(mut out) = done else {
            return Err(unroll.and_then(|u| u.marks.lost));
        };
        if let Some(stop) = stop {
            out.insert(0, set_flag(&stop, false, span));
        }
        Ok(out)
    }

    /// `out` with the iterations of the innermost loop after it; `None` when
    /// their number is not known or too large.
    fn iterations(
        &mut self,
        env: &mut Env,
        s: &SyntaxNode,
        parts: &Parts,
        mut out: Vec<Stmt>,
        span: Span,
        entered: &mut bool,
    ) -> Option<Vec<Stmt>> {
        use SyntaxKind::*;
        let at = self.jumps.targets.len().checked_sub(1)?;
        let next = self.jumps.targets[at].next.clone();
        let stop = self.jumps.targets[at].stop.clone();
        let has_entry = |me: &Self| {
            let u = me.jumps.targets[at].unroll.as_ref();
            u.is_some_and(|u| u.entry.is_some())
        };
        let raised = |me: &Self| -> Vec<String> {
            let own = |r: &&String| me.jumps.targets[at].raised.contains(*r);
            me.jumps.raised.iter().filter(own).cloned().collect()
        };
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
        let at_start = is_initial(s) && only_sets(s);
        let limit = if at_start {
            INITIAL_LIMIT
        } else {
            UNROLL_LIMIT
        };
        let spare = if at_start { self.initial_left } else { 0 };
        let left = self.unroll_left.unwrap_or(0) / parts.size + spare / parts.size;
        let most = limit.min(left as u64);
        let is_too_long = match (s.kind(), &parts.cond) {
            (RepeatStmt, _) => count > most,
            (ForeachStmt, _) => {
                let sizes = indexes.iter().map(|i| dim_size((i.left, i.right)));
                sizes.fold(1, |n: u64, size| n.saturating_mul(size.into())) > most
            }
            (_, None) => true,
            (_, Some(c)) if deciding.is_empty() => self.known_truth(env, c) == Some(true),
            (_, Some(c)) => self.outlasts(env, s, c, most).unwrap_or(false),
        };
        // Its rounds would use up those that other loops have left.
        if is_too_long && !self.can_leave(s) {
            *entered = true;
            return None;
        }
        for n in 0..=limit {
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
                if go.is_none() || s.kind() == RepeatStmt || has_entry(self) {
                    return None;
                }
                let stopped = raised(self);
                for e in self.lower_effects(env, cond, true, span) {
                    out.push(guarded(e, &stopped, span));
                }
            }
            let started = self.started(at, n, span);
            if go == Some(false) {
                let cond = parts.cond.as_ref();
                if started.is_some() && !cond.is_some_and(|c| self.stays_false(env, at, c)) {
                    return None;
                }
                if nested.is_empty() && raised(self).is_empty() && !has_entry(self) {
                    let frame = env.locals.last()?;
                    let exit = frame.names.iter().filter_map(|(n, sym)| match sym {
                        Sym::Const { value, .. } => Some((n.clone(), Value::clone(value))),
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
            let left = match self.unroll_left.as_mut() {
                Some(left) if *left >= parts.size => left,
                _ if at_start => &mut self.initial_left,
                _ => return None,
            };
            if n >= limit || *left < parts.size {
                return None;
            }
            *left -= parts.size;
            if go.is_none() {
                let cond = parts.cond.as_ref()?;
                if self.is_const(env, cond) || nested.len() >= NESTED_LIMIT {
                    return None;
                }
                let cond = self.lower_expr(env, cond, span);
                if let Some(started) = &started {
                    let stopped = raised(self);
                    let end = guarded_by(not(cond), self.raise(&stop, span));
                    out.push(guarded(guarded_by(started.clone(), end), &stopped, span));
                } else {
                    nested.push((std::mem::take(&mut out), raised(self), cond));
                }
                let marks = &mut self.jumps.targets[at].unroll.as_mut()?.marks;
                marks.open = true;
                marks.doubtful |= nested.len() > 1;
            }
            if started.is_some() {
                self.jumps.branches += 1;
                let marks = &mut self.jumps.targets[at].unroll.as_mut()?.marks;
                marks.open = true;
                marks.doubtful = true;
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
            let once_started = |s: Stmt| match &started {
                Some(started) => guarded_by(started.clone(), s),
                None => s,
            };
            if started.is_some() {
                self.jumps.branches -= 1;
            }
            if !matches!(body, Stmt::Null) {
                out.push(guarded(once_started(body), &stopped, span));
            }
            let is_over = |me: &Self| {
                let u = me.jumps.targets[at].unroll.as_ref();
                u.is_some_and(|u| u.marks.lost.is_some() || u.marks.ended)
            };
            if !is_over(self) {
                let stopped = raised(self);
                for step in &parts.steps {
                    let step = self.lower_expr_stmt(env, step, span);
                    out.push(guarded(once_started(step), &stopped, span));
                }
            }
            if is_over(self) {
                let u = self.jumps.targets[at].unroll.as_ref()?;
                return u.marks.lost.is_none().then(|| unnest(nested, out, span));
            }
        }
        None
    }

    /// Whether loop `s` has more than `most` rounds for certain: `cond`
    /// compares a variable that the loop only counts up or down with a
    /// constant, and still holds after that many.
    fn outlasts(
        &mut self,
        env: &mut Env,
        s: &SyntaxNode,
        cond: &SyntaxNode,
        most: u64,
    ) -> Option<bool> {
        use SyntaxKind::*;
        let sides: Vec<SyntaxNode> = ast::exprs(cond).collect();
        let (Lt | Le | Gt | Ge, [a, b]) = (ast::operator(cond)?, sides.as_slice()) else {
            return None;
        };
        let frame = env.locals.last()?;
        let counts = |e: &SyntaxNode| {
            let name = simple_name(e)?;
            frame.names.contains_key(&name).then_some(name)
        };
        let (name, bound) = match (counts(a), counts(b)) {
            (Some(name), None) => (name, b),
            (None, Some(name)) => (name, a),
            _ => return None,
        };
        let writes = s.descendants().filter(|n| match n.kind() {
            ForInit => ast::name_of(n).is_none() && n.parent().as_ref() != Some(s),
            k => is_assignment(k),
        });
        let mut own = writes.filter(|n| {
            let target = ast::first_expr(n);
            target.is_some_and(|t| roots(&t).contains(&name))
        });
        let (Some(step), None) = (own.next(), own.next()) else {
            return None;
        };
        let by = amount(&step, &name)?;
        let mut around = step.ancestors().take_while(|a| a != s);
        if around.any(|a| is_loop(a.kind())) || by.iter().any(|by| !effects(by).is_empty()) {
            return None;
        }

        let before = env.locals.last()?.names.get(&name).cloned()?;
        let start = known_value(env, &name)?;
        let from = start.to_i64()?;
        self.assign_const(env, &step);
        let by_round = known_value(env, &name).and_then(|v| v.to_i64()?.checked_sub(from));
        let last =
            by_round.and_then(|k| from.checked_add(k.checked_mul(i64::try_from(most).ok()?)?));
        let end = last
            .map(|n| LogicVec::from_i64(start.width(), n, start.is_signed()))
            .filter(|v| v.to_i64() == last);
        let at_end = end.is_some_and(|v| {
            set_value(env, &name, v);
            self.known_truth(env, cond) == Some(true)
        });
        env.locals.last_mut()?.names.insert(name.clone(), before);
        if !at_end || self.known_truth(env, cond) != Some(true) {
            return None;
        }

        // Of two values with different signs, an unsigned comparison takes
        // the negative one for the greater.
        let in_order =
            (from >= 0 && last? >= 0) || (self.shape(env, a).signed && self.shape(env, b).signed);
        let changed = self.all_changed(env, s);
        let is_fixed = |me: &mut Self, e: &SyntaxNode| {
            me.is_const(env, e) && names(e).all(|n| n != name && !changed.contains(&n))
        };
        Some(
            in_order
                && !self.changed_by_calls(env, s).contains(&name)
                && is_fixed(self, bound)
                && by.is_none_or(|by| is_fixed(self, &by)),
        )
    }

    /// Whether something in loop `s` may end it: a jump, or a task that
    /// disables a block around it.
    fn can_leave(&self, s: &SyntaxNode) -> bool {
        use SyntaxKind::*;
        let in_block = self.jumps.blocks().next().is_some();
        s.descendants().any(|n| match n.kind() {
            BreakStmt | DisableStmt | ReturnStmt => true,
            ExprStmt if in_block => {
                let called = ast::first_expr(&n);
                called.is_some_and(|e| matches!(e.kind(), CallExpr | NameExpr | MemberExpr))
            }
            _ => false,
        })
    }

    /// Whether a jump, or the end of a loop at run time, may keep the
    /// statement being lowered from running.
    pub(crate) fn may_be_skipped(&self) -> bool {
        let mut unrolls = self.jumps.targets.iter().flat_map(|t| &t.unroll);
        !self.jumps.raised.is_empty() || unrolls.any(|u| u.marks.doubtful)
    }

    /// Notes that a `return` may keep the rest of the loops around it from
    /// running.
    pub(crate) fn doubt_loops(&mut self) {
        let unrolls = self.jumps.targets.iter_mut().flat_map(|t| &mut t.unroll);
        unrolls.for_each(|u| u.marks.doubtful = true);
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
            frame.names.insert(
                name,
                Sym::Signal {
                    ty: ty.into(),
                    id: None,
                },
            );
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
        let mut out = Vec::new();
        for c in header {
            if let Some(Start { value, .. }) = &c.start {
                let place = Expr {
                    kind: ExprKind::Local(env.local_name(&c.name)),
                    ..value.clone()
                };
                out.push(assign(place, value.clone(), span));
            }
        }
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
        let body = Box::new(Stmt::Block(body));
        out.push(Stmt::Loop { body, span });
        Stmt::Block(out)
    }
}

/// The least and greatest value of a shape of at most 64 bits.
fn limits(s: Shape) -> (i128, i128) {
    match s.signed {
        true => (-(1 << (s.width - 1)), (1 << (s.width - 1)) - 1),
        false => (0, (1 << s.width) - 1),
    }
}

fn is_initial(s: &SyntaxNode) -> bool {
    s.ancestors()
        .any(|a| a.kind() == SyntaxKind::InitialConstruct)
}

/// Whether loop `s` and the loops around it only set values: no round waits or
/// calls a system task, such as `$display`.
fn only_sets(s: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    let outermost = s.ancestors().filter(|a| is_loop(a.kind())).last();
    let is_wait = |k| matches!(k, DelayControl | EventControl | WaitStmt);
    outermost.is_some_and(|l| {
        let mut statements = l.descendants().filter(|n| n.kind() == ExprStmt);
        !ast::contains(&l, is_wait)
            && !statements.any(|n| ast::first_expr(&n).is_some_and(|e| e.kind() == SystemCallExpr))
    })
}

/// Constants that consecutive statements assign to neighboring bits.
struct Run {
    first: Stmt,
    target: (SignalId, bool),
    lsb: u32,
    end: u32,
    /// The highest bits first.
    parts: VecDeque<LogicVec>,
}

impl Run {
    fn starts(s: &Stmt) -> Option<Run> {
        let Stmt::Assign {
            lhs, rhs, blocking, ..
        } = s
        else {
            return None;
        };
        let ([target], ExprKind::Const(v)) = (lhs.as_slice(), &rhs.kind) else {
            return None;
        };
        let ExprKind::Signal { signal, lsb } = target.kind else {
            return None;
        };
        (v.width() == target.width).then(|| Run {
            first: s.clone(),
            target: (signal, *blocking),
            lsb,
            end: lsb.saturating_add(v.width()),
            parts: VecDeque::from([v.clone()]),
        })
    }

    /// Takes the bits of `next` when they are beside these.
    fn takes(&mut self, next: &mut Run) -> bool {
        let width = self.end.max(next.end) - self.lsb.min(next.lsb);
        if self.target != next.target || width > verilox_const::MAX_WIDTH {
            return false;
        }
        if self.end == next.lsb {
            self.end = next.end;
            next.parts
                .drain(..)
                .rev()
                .for_each(|v| self.parts.push_front(v));
        } else if self.lsb == next.end {
            self.lsb = next.lsb;
            self.parts.append(&mut next.parts);
        } else {
            return false;
        }
        true
    }

    fn statement(mut self) -> Stmt {
        let value = LogicVec::concat(self.parts.make_contiguous());
        if let (Some(value), Stmt::Assign { lhs, rhs, .. }) = (value, &mut self.first) {
            for target in lhs {
                target.width = value.width();
                target.kind = ExprKind::Signal {
                    signal: self.target.0,
                    lsb: self.lsb,
                };
            }
            *rhs = constant(value, rhs.span);
        }
        self.first
    }
}

/// `stmts` with the constants for neighboring bits of a signal, as a loop
/// that fills an array leaves them, in one assignment.
fn join_constants(stmts: Vec<Stmt>) -> Vec<Stmt> {
    let mut out = Vec::new();
    let mut run: Option<Run> = None;
    let mut open: Vec<Stmt> = stmts.into_iter().rev().collect();
    while let Some(s) = open.pop() {
        let s = match s {
            Stmt::Null => continue,
            Stmt::Block(inner) => {
                open.extend(inner.into_iter().rev());
                continue;
            }
            s => s,
        };
        let mut next = Run::starts(&s);
        if let (Some(run), Some(next)) = (&mut run, &mut next) {
            if run.takes(next) {
                continue;
            }
        }
        out.extend(run.take().map(Run::statement));
        match next {
            Some(_) => run = next,
            None => out.push(s),
        }
    }
    out.extend(run.map(Run::statement));
    out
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

/// Gives the constant `name` of a loop another value.
fn set_value(env: &mut Env, name: &str, v: LogicVec) {
    let mut frames = env.locals.iter_mut().rev();
    if let Some(Sym::Const { value, .. }) = frames.find_map(|f| f.names.get_mut(name)) {
        *value = Rc::new(Value::Logic(v));
    }
}

pub(crate) fn index_const(value: i64) -> Sym {
    Sym::constant(Value::Logic(LogicVec::from_i64(32, value, true)), Ty::int())
}

/// The constants whose change lets a loop end: all of them when its
/// condition is constant, else those `deciding` names.
fn consts(f: &Frame, go: Option<bool>, deciding: &BTreeSet<String>) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = f
        .names
        .iter()
        .filter(|(n, _)| go.is_some() || deciding.contains(*n))
        .filter_map(|(n, s)| match s {
            Sym::Const { value, .. } => Some((n.clone(), Value::clone(value))),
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
        k if is_assignment(k) && in_branch(&n, s) => ast::first_expr(&n)
            .as_ref()
            .map(roots)
            .unwrap_or_default()
            .iter()
            .any(|r| frame.names.contains_key(r)),
        _ => false,
    })
}
