// SPDX-License-Identifier: Apache-2.0
use std::rc::Rc;

use verilox_const::LogicVec;
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::check::Res;
use crate::elab::{truth, Conn, Elab};
use crate::eval::{is_assign_op, select_elem, string_bits, CastTo};
use crate::ir::{
    BinaryOp, CaseKind, Connection, Edge, Event, Expr, ExprKind, Function, FunctionArg, Process,
    ProcessKind, Qualifier, SignalId, Stmt, UnaryOp,
};
use crate::scope::{Env, Frame, FrameId, Sym};
use crate::ty::{dim_size, Base, Ty, Value};
use crate::InstanceId;

const UNROLL_LIMIT: usize = 1 << 12;
/// Syntax nodes the procedural `for` loops of one instance may lower in total
/// while unrolling, each iteration counting its whole loop, so nested loops,
/// long bodies and generate copies do not multiply `UNROLL_LIMIT`.
pub(crate) const UNROLL_NODES: usize = 1 << 18;

/// Values of the constant locals, the only state a loop step changes.
fn local_consts(env: &Env) -> Vec<Value> {
    env.locals
        .iter()
        .flat_map(|f| f.names.values())
        .filter_map(|s| match s {
            Sym::Const { value, .. } => Some(value.clone()),
            _ => None,
        })
        .collect()
}

/// Width of a type including its unpacked dimensions.
pub(crate) fn total_width(t: &Ty) -> u32 {
    t.unpacked_sizes()
        .iter()
        .fold(t.width(), |w, &n| w.saturating_mul(n))
}

/// Bits `lsb..lsb + width` of an expression. Bitwise operations are sliced
/// through, and so are the low bits of `+`, `-`, `*` and `<<`, which depend
/// only on the low bits of their operands.
fn slice_expr(e: &Expr, lsb: u32, width: u32) -> Expr {
    if lsb == 0 && width == e.width {
        return e.clone();
    }
    let same = |x: &Expr| x.width == e.width;
    let kind = match &e.kind {
        ExprKind::Signal {
            signal: sig,
            lsb: l,
        } => ExprKind::Signal {
            signal: *sig,
            lsb: l.saturating_add(lsb),
        },
        ExprKind::Local(name) => ExprKind::LocalBits {
            name: name.clone(),
            lsb,
        },
        ExprKind::LocalBits { name, lsb: l } => ExprKind::LocalBits {
            name: name.clone(),
            lsb: l.saturating_add(lsb),
        },
        ExprKind::Slice { base, lsb: l } => ExprKind::Slice {
            base: base.clone(),
            lsb: l.saturating_add(lsb),
        },
        ExprKind::Const(v) => ExprKind::Const(v.part_select(Some(i64::from(lsb)), width)),
        ExprKind::Concat(parts) => {
            let mut hi: u32 = parts.iter().map(|p| p.width).fold(0, u32::saturating_add);
            let end = lsb.saturating_add(width);
            let mut pieces = Vec::new();
            for p in parts {
                let lo = hi.saturating_sub(p.width);
                let (a, b) = (lsb.max(lo), end.min(hi));
                if a < b {
                    pieces.push(slice_expr(p, a - lo, b - a));
                }
                hi = lo;
            }
            match <[Expr; 1]>::try_from(pieces) {
                Ok([one]) => return one,
                Err(pieces) => ExprKind::Concat(pieces),
            }
        }
        ExprKind::Unary(UnaryOp::Not, x) if same(x) => {
            ExprKind::Unary(UnaryOp::Not, Box::new(slice_expr(x, lsb, width)))
        }
        ExprKind::Binary(
            op @ (BinaryOp::And | BinaryOp::Or | BinaryOp::Xor | BinaryOp::Xnor),
            a,
            b,
        ) if same(a) && same(b) => ExprKind::Binary(
            *op,
            Box::new(slice_expr(a, lsb, width)),
            Box::new(slice_expr(b, lsb, width)),
        ),
        ExprKind::Cond(c, a, b) if same(a) && same(b) => ExprKind::Cond(
            c.clone(),
            Box::new(slice_expr(a, lsb, width)),
            Box::new(slice_expr(b, lsb, width)),
        ),
        ExprKind::Binary(op @ (BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul), a, b)
            if lsb == 0 && same(a) && same(b) =>
        {
            ExprKind::Binary(
                *op,
                Box::new(slice_expr(a, 0, width)),
                Box::new(slice_expr(b, 0, width)),
            )
        }
        ExprKind::Binary(op @ (BinaryOp::Shl | BinaryOp::AShl), a, b) if lsb == 0 && same(a) => {
            ExprKind::Binary(*op, Box::new(slice_expr(a, 0, width)), b.clone())
        }
        ExprKind::Unary(op @ (UnaryOp::Neg | UnaryOp::Plus), x) if lsb == 0 && same(x) => {
            ExprKind::Unary(*op, Box::new(slice_expr(x, 0, width)))
        }
        _ => ExprKind::Slice {
            base: Box::new(e.clone()),
            lsb,
        },
    };
    Expr {
        kind,
        width,
        signed: false,
        span: e.span,
    }
}

/// Gives the unsized literals in `e`, which `lower_operand` leaves with
/// width 0, the width of their context (LRM 5.7.1): `width`, or that of the
/// other operands when they are wider.
fn settle(e: Expr, width: u32) -> Expr {
    let unsized_literal =
        |e: &Expr| e.width == 0 && matches!(&e.kind, ExprKind::Const(v) if v.width() == 1);
    let mut found = false;
    e.visit(&mut |e| found |= unsized_literal(e));
    if !found {
        return e;
    }
    let width = width.max(e.width).max(1);
    let sub = |x: Box<Expr>| Box::new(settle(*x, width));
    use BinaryOp as B;
    let (kind, width) = match e.kind {
        ExprKind::Const(v) if e.width == 0 => {
            (ExprKind::Const(LogicVec::fill(width, v.get(0))), width)
        }
        ExprKind::Binary(op @ (B::Shl | B::Shr | B::AShl | B::AShr | B::Pow), a, b) => {
            let a = sub(a);
            let w = a.width;
            (ExprKind::Binary(op, a, b), w)
        }
        ExprKind::Binary(op, a, b) => {
            let (a, b) = (sub(a), sub(b));
            let w = a.width.max(b.width);
            (ExprKind::Binary(op, a, b), w)
        }
        ExprKind::Unary(op, a) => {
            let a = sub(a);
            let w = a.width;
            (ExprKind::Unary(op, a), w)
        }
        ExprKind::Cond(c, a, b) => {
            let (a, b) = (sub(a), sub(b));
            let w = a.width.max(b.width);
            (ExprKind::Cond(c, a, b), w)
        }
        kind => (kind, e.width),
    };
    Expr {
        kind,
        width,
        signed: e.signed,
        span: e.span,
    }
}

/// `e` extended to `width` bits the way an assignment extends its right-hand
/// side (LRM 11.8.2): context-determined operators pass the width down to
/// their operands, and the other operands are sign-extended when `signed`,
/// zero-extended otherwise.
fn widen(e: Expr, width: u32, signed: bool) -> Expr {
    if e.width >= width {
        return e;
    }
    let span = e.span;
    let sub = |x: Box<Expr>| Box::new(widen(*x, width, signed));
    use BinaryOp as B;
    let kind = match e.kind {
        ExprKind::Binary(
            op @ (B::Add | B::Sub | B::Mul | B::Div | B::Mod | B::And | B::Or | B::Xor | B::Xnor),
            a,
            b,
        ) => ExprKind::Binary(op, sub(a), sub(b)),
        ExprKind::Binary(op @ (B::Shl | B::Shr | B::AShl | B::AShr | B::Pow), a, b) => {
            ExprKind::Binary(op, sub(a), b)
        }
        ExprKind::Unary(op @ (UnaryOp::Plus | UnaryOp::Neg | UnaryOp::Not), a) => {
            ExprKind::Unary(op, sub(a))
        }
        ExprKind::Cond(c, a, b) => ExprKind::Cond(c, sub(a), sub(b)),
        ExprKind::Const(v) => {
            ExprKind::Const(v.with_signed(signed).resize(width).with_signed(e.signed))
        }
        kind => {
            let pad = width - e.width;
            let leaf = Expr {
                kind,
                width: e.width,
                signed: e.signed,
                span,
            };
            let fill = if signed && e.width > 0 {
                ExprKind::Replicate(pad, Box::new(slice_expr(&leaf, e.width - 1, 1)))
            } else {
                ExprKind::Const(LogicVec::zeros(pad))
            };
            let fill = Expr {
                kind: fill,
                width: pad,
                signed: false,
                span,
            };
            match e.width {
                0 => fill.kind,
                _ => ExprKind::Concat(vec![fill, leaf]),
            }
        }
    };
    Expr {
        kind,
        width,
        signed: e.signed,
        span,
    }
}

/// `e` cut or extended to `width` bits, keeping its signedness.
fn resize_expr(e: Expr, width: u32) -> Expr {
    if e.width < width {
        let signed = e.signed;
        widen(e, width, signed)
    } else if e.width > width {
        Expr {
            signed: e.signed,
            ..slice_expr(&e, 0, width)
        }
    } else {
        e
    }
}

/// A value's bits; an unpacked array puts its leftmost element in the
/// highest bits.
pub(crate) fn flatten(v: &Value) -> Option<LogicVec> {
    match v {
        Value::Logic(l) => Some(l.clone()),
        Value::Array(items) => {
            let parts = items.iter().map(flatten).collect::<Option<Vec<_>>>()?;
            LogicVec::concat(&parts)
        }
        _ => None,
    }
}

/// Whether the value of `e` can be an assignment pattern, which then takes
/// its type from the assignment: the pattern itself, or a `?:` branch.
fn yields_pattern(e: &SyntaxNode) -> bool {
    match e.kind() {
        SyntaxKind::AssignPatternExpr => true,
        SyntaxKind::ParenExpr => ast::exprs(e).first().is_some_and(yields_pattern),
        SyntaxKind::ConditionalExpr => ast::exprs(e).iter().skip(1).any(yields_pattern),
        _ => false,
    }
}

/// `n` copies of `e`.
fn replicate(e: Expr, n: u32, span: Span) -> Expr {
    if n == 1 {
        return e;
    }
    Expr {
        width: e.width.saturating_mul(n),
        signed: false,
        span,
        kind: ExprKind::Replicate(n, Box::new(e)),
    }
}

/// The value of a member or element a pattern leaves unassigned: x, or 0
/// for a 2-state type.
fn unset(ty: &Ty, span: Span) -> Expr {
    let width = total_width(ty).max(1);
    let v = if ty.four_state {
        LogicVec::xs(width)
    } else {
        LogicVec::zeros(width)
    };
    Expr {
        width,
        signed: false,
        span,
        kind: ExprKind::Const(v),
    }
}

/// `e` read with the given signedness, through `$signed` or `$unsigned`
/// when that differs from its own.
fn with_sign(e: Expr, signed: bool) -> Expr {
    if e.signed == signed {
        return e;
    }
    let name = if signed { "$signed" } else { "$unsigned" };
    Expr {
        width: e.width,
        signed,
        span: e.span,
        kind: ExprKind::Call(name.into(), vec![e]),
    }
}

/// `break`, `continue` and `disable` of an enclosing block set a flag, a
/// local of the procedure, and the statements they skip run only while it is
/// clear.
#[derive(Default)]
pub(crate) struct Jumps {
    /// Loops and named blocks around the statement being lowered.
    targets: Vec<JumpTarget>,
    /// Flags that statements lowered so far may have set.
    raised: Vec<String>,
    count: u32,
}

struct JumpTarget {
    /// Name of a block; `None` for a loop.
    block: Option<String>,
    /// Flags that end the block or loop, and that end one iteration.
    stop: String,
    next: String,
}

fn flag(name: &str, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Local(name.to_string()),
        width: 1,
        signed: false,
        span,
    }
}

fn set_flag(name: &str, value: bool, span: Span) -> Stmt {
    Stmt::Assign {
        lhs: vec![flag(name, span)],
        rhs: Expr {
            kind: ExprKind::Const(LogicVec::from_u64(1, u64::from(value), false)),
            width: 1,
            signed: false,
            span,
        },
        blocking: true,
        span,
    }
}

/// `s`, skipped once one of `raised` is set.
fn guarded(s: Stmt, raised: &[String], span: Span) -> Stmt {
    let bit = |kind| Expr {
        kind,
        width: 1,
        signed: false,
        span,
    };
    let any = raised
        .iter()
        .map(|f| flag(f, span))
        .reduce(|a, b| bit(ExprKind::Binary(BinaryOp::LogOr, Box::new(a), Box::new(b))));
    match (any, s) {
        (_, Stmt::Null) => Stmt::Null,
        (None, s) => s,
        (Some(any), s) => Stmt::If {
            cond: bit(ExprKind::Unary(UnaryOp::LogNot, Box::new(any))),
            then_branch: Box::new(s),
            else_branch: None,
            qualifier: Qualifier::None,
        },
    }
}

/// Whether the procedure around loop `s` uses `name` after it, other than
/// as the variable of another loop.
fn read_after(s: &SyntaxNode, name: &str) -> bool {
    use SyntaxKind::*;
    let body = s
        .ancestors()
        .find(|n| matches!(n.kind(), AlwaysConstruct | FunctionDecl | TaskDecl));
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
            .filter(|n| n.text_range().start() >= s.text_range().end())
            .any(|n| ast::path_segments(&n).last().is_some_and(|x| x == name) && !own(&n))
    })
}

/// Where selected bits live.
#[derive(Clone)]
enum Home {
    Signal(SignalId),
    Local(String),
}

/// What a reference expression selects; `root` is the width of the whole
/// signal or local.
enum Target {
    Bits {
        home: Home,
        ty: Ty,
        lsb: u32,
        width: u32,
        root: u32,
    },
    /// Bits reached through a run-time index.
    Run { place: Expr, ty: Ty },
    /// A select outside the signal (LRM 11.5.1): reads x, writes nothing.
    Outside { ty: Ty },
}

/// The bits a select takes from a value of type `ty`.
pub(crate) enum Picked {
    /// Bits `lsb..lsb + width`.
    Fixed {
        lsb: u32,
        width: u32,
        ty: Ty,
    },
    /// `width` bits from `bias + stride * index`.
    Run {
        index: SyntaxNode,
        stride: i64,
        bias: i64,
        width: u32,
        ty: Ty,
    },
    Outside {
        ty: Ty,
    },
}

impl Picked {
    fn into_ty(self) -> Ty {
        match self {
            Picked::Fixed { ty, .. } | Picked::Run { ty, .. } | Picked::Outside { ty } => ty,
        }
    }
}

/// The index of element `(outer, inner)` of two nested unpacked dimensions,
/// the inner one with `size` elements: `ratio * outer + inner`.
fn joined_index(outer: Expr, inner: Expr, ratio: i64, size: u32) -> Expr {
    let span = outer.span;
    let fills = inner.width < 32 && 1u32 << inner.width == size;
    if !inner.signed && !outer.signed && fills && ratio == i64::from(size) {
        return Expr {
            width: outer.width.saturating_add(inner.width),
            signed: false,
            span,
            kind: ExprKind::Concat(vec![outer, inner]),
        };
    }
    let width = outer.width.max(inner.width).max(32);
    let wide = |e: Expr| with_sign(resize_expr(e, width), true);
    let mk = |kind| Expr {
        kind,
        width,
        signed: true,
        span,
    };
    let ratio = LogicVec::from_i64(width, ratio, true);
    let scaled = mk(ExprKind::Binary(
        BinaryOp::Mul,
        Box::new(wide(outer)),
        Box::new(mk(ExprKind::Const(ratio))),
    ));
    mk(ExprKind::Binary(
        BinaryOp::Add,
        Box::new(scaled),
        Box::new(wide(inner)),
    ))
}

fn unary_op(k: SyntaxKind) -> Option<UnaryOp> {
    use SyntaxKind::*;
    Some(match k {
        Plus => UnaryOp::Plus,
        Minus => UnaryOp::Neg,
        Tilde => UnaryOp::Not,
        Bang => UnaryOp::LogNot,
        Amp => UnaryOp::RedAnd,
        TildeAmp => UnaryOp::RedNand,
        Pipe => UnaryOp::RedOr,
        TildePipe => UnaryOp::RedNor,
        Caret => UnaryOp::RedXor,
        TildeCaret | CaretTilde => UnaryOp::RedXnor,
        _ => return None,
    })
}

fn binary_op(k: SyntaxKind) -> Option<BinaryOp> {
    use SyntaxKind::*;
    Some(match k {
        Plus | PlusEq => BinaryOp::Add,
        Minus | MinusEq => BinaryOp::Sub,
        Star | StarEq => BinaryOp::Mul,
        Slash | SlashEq => BinaryOp::Div,
        Percent | PercentEq => BinaryOp::Mod,
        StarStar => BinaryOp::Pow,
        Amp | AmpEq => BinaryOp::And,
        Pipe | PipeEq => BinaryOp::Or,
        Caret | CaretEq => BinaryOp::Xor,
        TildeCaret | CaretTilde => BinaryOp::Xnor,
        Shl | ShlEq => BinaryOp::Shl,
        Shr | ShrEq => BinaryOp::Shr,
        AShl | AShlEq => BinaryOp::AShl,
        AShr | AShrEq => BinaryOp::AShr,
        EqEq => BinaryOp::Eq,
        BangEq => BinaryOp::Ne,
        EqEqEq => BinaryOp::CaseEq,
        BangEqEq => BinaryOp::CaseNe,
        EqEqQuestion => BinaryOp::WildEq,
        BangEqQuestion => BinaryOp::WildNe,
        Lt => BinaryOp::Lt,
        Le => BinaryOp::Le,
        Gt => BinaryOp::Gt,
        Ge => BinaryOp::Ge,
        AmpAmp => BinaryOp::LogAnd,
        PipePipe => BinaryOp::LogOr,
        Arrow => BinaryOp::Implies,
        DoubleArrow => BinaryOp::Iff,
        _ => return None,
    })
}

/// The unbounded `$` side of a value range.
/// Whether a statement has a loop that did not unroll.
fn has_loop(s: &Stmt) -> bool {
    match s {
        Stmt::Loop(_) => true,
        Stmt::Block(v) => v.iter().any(has_loop),
        Stmt::If {
            then_branch,
            else_branch,
            ..
        } => has_loop(then_branch) || else_branch.as_deref().is_some_and(has_loop),
        Stmt::Case { items, default, .. } => {
            items.iter().any(|i| has_loop(&i.body)) || default.as_deref().is_some_and(has_loop)
        }
        _ => false,
    }
}

/// Whether a function assigns to its argument `name`.
fn assigns(f: &SyntaxNode, name: &str) -> bool {
    f.descendants()
        .filter(|n| matches!(n.kind(), SyntaxKind::AssignExpr | SyntaxKind::IncDecExpr))
        .filter_map(|n| ast::exprs(&n).into_iter().next())
        .flat_map(|target| target.descendants_with_tokens())
        .any(|t| t.as_token().is_some_and(|t| t.text() == name))
}

fn is_dollar(e: &SyntaxNode) -> bool {
    e.kind() == SyntaxKind::LiteralExpr
        && ast::first_token(e).is_some_and(|t| t.kind() == SyntaxKind::Dollar)
}

fn qualifier(node: &SyntaxNode) -> Qualifier {
    if ast::has_token(node, SyntaxKind::KwUnique) {
        Qualifier::Unique
    } else if ast::has_token(node, SyntaxKind::KwUnique0) {
        Qualifier::Unique0
    } else if ast::has_token(node, SyntaxKind::KwPriority) {
        Qualifier::Priority
    } else {
        Qualifier::None
    }
}

impl Elab<'_> {
    fn span_of(&self, n: &SyntaxNode) -> Option<Span> {
        match self.cur_unit {
            Some(u) => self.lib.span_in(u, n),
            None => self.lib.span(n),
        }
    }

    fn span_or(&self, n: &SyntaxNode, dflt: Span) -> Span {
        self.span_of(n).unwrap_or(dflt)
    }

    fn span_or_own(&mut self, n: &SyntaxNode, cur: InstanceId) -> Span {
        self.span_of(n).unwrap_or_else(|| self.own_span(cur))
    }

    fn opaque(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Expr {
        fn operands(n: &SyntaxNode, out: &mut Vec<SyntaxNode>) {
            for c in n.children() {
                match c.kind() {
                    SyntaxKind::Error | SyntaxKind::DataType => {}
                    k if ast::is_expr(k) => out.push(c),
                    _ => operands(&c, out),
                }
            }
        }
        let mut nodes = Vec::new();
        operands(e, &mut nodes);
        let parts: Vec<Expr> = nodes
            .iter()
            .filter(|n| !matches!(self.lookup_expr(env, n), Some(Sym::Type(_))))
            .cloned()
            .collect::<Vec<_>>()
            .iter()
            .map(|n| self.lower_expr(env, n, dflt))
            .collect();
        let s = self.shape(env, e);
        Expr {
            kind: ExprKind::Opaque(parts),
            width: s.width,
            signed: s.signed,
            span: self.span_or(e, dflt),
        }
    }

    /// Lowers a self-determined expression: constants folded, references
    /// resolved.
    pub(crate) fn lower_expr(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Expr {
        self.lower_sized(env, e, dflt, 0)
    }

    /// Lowers an expression in a context of `width` bits.
    fn lower_sized(&mut self, env: &Env, e: &SyntaxNode, dflt: Span, width: u32) -> Expr {
        let e = self.lower_operand(env, e, dflt);
        settle(e, width)
    }

    /// Lowers an expression whose context is not known yet: `'0`, `'1`,
    /// `'x` and `'z` are left for `settle`.
    fn lower_operand(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Expr {
        use SyntaxKind::*;
        let span = self.span_or(e, dflt);
        // Only operands whose value does not depend on the width of the
        // context are folded here (LRM 11.6.1); assignments fold whole
        // constant right-hand sides at the target width.
        let context_free = matches!(
            e.kind(),
            LiteralExpr
                | NameExpr
                | MemberExpr
                | SelectExpr
                | CallExpr
                | SystemCallExpr
                | CastExpr
                | ConcatExpr
                | ReplicationExpr
                | InsideExpr
        ) && !(e.kind() == ReplicationExpr && self.shape(env, e).width == 0);
        if context_free {
            let value = match self.try_const(env, e) {
                Some(Value::Logic(v)) => Some(v),
                Some(Value::Str(s)) if e.kind() == LiteralExpr => Some(string_bits(&s)),
                _ => None,
            };
            if let Some(v) = value {
                let fill = ast::first_token(e)
                    .is_some_and(|t| e.kind() == LiteralExpr && t.kind() == UnbasedUnsized);
                return Expr {
                    width: if fill { 0 } else { v.width() },
                    signed: v.is_signed(),
                    kind: ExprKind::Const(v),
                    span,
                };
            }
        }
        let sub = ast::exprs(e);
        let mk = |kind, width, signed| Expr {
            kind,
            width,
            signed,
            span,
        };
        match e.kind() {
            ParenExpr => match sub.first() {
                Some(x) => self.lower_operand(env, x, dflt),
                None => mk(ExprKind::Opaque(Vec::new()), 1, false),
            },
            NameExpr | MemberExpr | SelectExpr => self.lower_ref(env, e, dflt),
            UnaryExpr => match (ast::operator(e).and_then(unary_op), sub.first()) {
                (Some(op), Some(a)) => {
                    let a = self.lower_operand(env, a, dflt);
                    let (a, w, sg) = match op {
                        UnaryOp::Plus | UnaryOp::Neg | UnaryOp::Not => {
                            let (w, sg) = (a.width, a.signed);
                            (a, w, sg)
                        }
                        _ => (settle(a, 0), 1, false),
                    };
                    mk(ExprKind::Unary(op, Box::new(a)), w, sg)
                }
                _ => self.opaque(env, e, dflt),
            },
            BinaryExpr => match (
                ast::operator(e).and_then(binary_op),
                sub.first(),
                sub.get(1),
            ) {
                (Some(op), Some(a), Some(b)) => {
                    let a = self.lower_operand(env, a, dflt);
                    let b = self.lower_operand(env, b, dflt);
                    use BinaryOp as B;
                    let wider = a.width.max(b.width);
                    let (a, b, w, sg) = match op {
                        B::Eq
                        | B::Ne
                        | B::CaseEq
                        | B::CaseNe
                        | B::WildEq
                        | B::WildNe
                        | B::Lt
                        | B::Le
                        | B::Gt
                        | B::Ge => (settle(a, wider), settle(b, wider), 1, false),
                        B::LogAnd | B::LogOr | B::Implies | B::Iff => {
                            (settle(a, 0), settle(b, 0), 1, false)
                        }
                        B::Shl | B::Shr | B::AShl | B::AShr | B::Pow => {
                            let (w, sg) = (a.width, a.signed);
                            (a, settle(b, 0), w, sg)
                        }
                        _ => {
                            let sg = a.signed && b.signed;
                            (a, b, wider, sg)
                        }
                    };
                    mk(ExprKind::Binary(op, Box::new(a), Box::new(b)), w, sg)
                }
                _ => self.opaque(env, e, dflt),
            },
            ConditionalExpr => match (sub.first(), sub.get(1), sub.get(2)) {
                (Some(c), Some(a), Some(b)) => {
                    let c = self.lower_expr(env, c, dflt);
                    let a = self.lower_operand(env, a, dflt);
                    let b = self.lower_operand(env, b, dflt);
                    let (w, sg) = (a.width.max(b.width), a.signed && b.signed);
                    mk(ExprKind::Cond(Box::new(c), Box::new(a), Box::new(b)), w, sg)
                }
                _ => self.opaque(env, e, dflt),
            },
            ConcatExpr => {
                let parts: Vec<Expr> = sub
                    .iter()
                    .map(|x| self.lower_expr(env, x, dflt))
                    .filter(|p| !matches!(p.kind, ExprKind::Replicate(0, _)))
                    .collect();
                let w = parts.iter().map(|p| p.width).fold(0, u32::saturating_add);
                mk(ExprKind::Concat(parts), w.max(1), false)
            }
            ReplicationExpr => {
                let n = sub
                    .first()
                    .and_then(|c| self.eval_self(env, c).as_i64())
                    .and_then(|n| u32::try_from(n).ok());
                match (n, sub.get(1)) {
                    (Some(n), Some(inner)) => {
                        let inner = self.lower_expr(env, inner, dflt);
                        let w = match n {
                            0 => 0,
                            n => inner.width.saturating_mul(n).max(1),
                        };
                        mk(ExprKind::Replicate(n, Box::new(inner)), w, false)
                    }
                    _ => self.opaque(env, e, dflt),
                }
            }
            CallExpr => {
                let written = ast::child(e, NameExpr)
                    .map(|n| ast::path_segments(&n).join("::"))
                    .unwrap_or_default();
                let name = self.record_function(env, e, &written).unwrap_or(written);
                let widths: Vec<u32> = self
                    .current()
                    .into_iter()
                    .flat_map(|cur| &self.instances[cur].functions)
                    .find(|f| f.name == name)
                    .map(|f| f.args.iter().map(|a| a.width).collect())
                    .unwrap_or_default();
                let args = self.call_args(env, e, &widths, dflt);
                let s = self.shape(env, e);
                mk(ExprKind::Call(name, args), s.width, s.signed)
            }
            SystemCallExpr => {
                let name = ast::first_token(e)
                    .map(|t| t.text().to_string())
                    .unwrap_or_default();
                let args = self.call_args(env, e, &[], dflt);
                let s = self.shape(env, e);
                mk(ExprKind::Call(name, args), s.width, s.signed)
            }
            CastExpr => self
                .lower_cast(env, e, &sub, dflt)
                .unwrap_or_else(|| self.opaque(env, e, dflt)),
            InsideExpr => self
                .lower_inside(env, &sub, span, dflt)
                .unwrap_or_else(|| self.opaque(env, e, dflt)),
            _ => self.opaque(env, e, dflt),
        }
    }

    /// LRM 6.24.1: a size or type cast converts its operand as an assignment
    /// to the target would; a sign cast only changes the signedness.
    fn lower_cast(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        sub: &[SyntaxNode],
        dflt: Span,
    ) -> Option<Expr> {
        let operand = sub
            .last()
            .filter(|x| e.children().next().as_ref() != Some(*x))?;
        match self.cast_target(env, e)? {
            CastTo::Sign(signed) => {
                let x = self.lower_expr(env, operand, dflt);
                Some(with_sign(x, signed))
            }
            CastTo::Width(w) => {
                let x = self.lower_sized(env, operand, dflt, w);
                Some(resize_expr(x, w))
            }
            CastTo::Ty(t) if t.is_integral() && t.unpacked.is_empty() => {
                let x = self.lower_sized(env, operand, dflt, t.width());
                Some(with_sign(resize_expr(x, t.width().max(1)), t.signed))
            }
            CastTo::Ty(_) => None,
        }
    }

    /// LRM 11.4.13: `a inside {...}` is true when `a` matches a value of the
    /// set (`==?`, so x and z in the value are wildcards) or lies in a range.
    fn lower_inside(
        &mut self,
        env: &Env,
        sub: &[SyntaxNode],
        span: Span,
        dflt: Span,
    ) -> Option<Expr> {
        let (a, items) = sub.split_first()?;
        for item in items {
            let supported = match item.kind() {
                SyntaxKind::RangeExpr => ast::exprs(item).len() == 2,
                _ => !self.is_unpacked(env, item),
            };
            if !supported {
                return None;
            }
        }
        let a = self.lower_expr(env, a, dflt);
        let bit = |kind| Expr {
            kind,
            width: 1,
            signed: false,
            span,
        };
        let cmp =
            |op, x: &Expr, y: Expr| bit(ExprKind::Binary(op, Box::new(x.clone()), Box::new(y)));
        let mut hits = Vec::new();
        for item in items {
            if item.kind() == SyntaxKind::RangeExpr {
                let bounds = ast::exprs(item);
                let [lo, hi] = bounds.as_slice() else {
                    continue;
                };
                let mut sides = Vec::new();
                for (op, bound) in [(BinaryOp::Ge, lo), (BinaryOp::Le, hi)] {
                    if !is_dollar(bound) {
                        let b = self.lower_expr(env, bound, dflt);
                        sides.push(cmp(op, &a, b));
                    }
                }
                hits.push(match <[Expr; 2]>::try_from(sides) {
                    Ok([ge, le]) => bit(ExprKind::Binary(
                        BinaryOp::LogAnd,
                        Box::new(ge),
                        Box::new(le),
                    )),
                    Err(mut one) => match one.pop() {
                        Some(side) => side,
                        None => bit(ExprKind::Const(LogicVec::from_u64(1, 1, false))),
                    },
                });
            } else {
                let v = self.lower_sized(env, item, dflt, a.width);
                let op = match &v.kind {
                    ExprKind::Const(c) if c.is_known() => BinaryOp::Eq,
                    _ => BinaryOp::WildEq,
                };
                hits.push(cmp(op, &a, v));
            }
        }
        hits.into_iter().reduce(|acc, hit| {
            bit(ExprKind::Binary(
                BinaryOp::LogOr,
                Box::new(acc),
                Box::new(hit),
            ))
        })
    }

    fn is_unpacked(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        matches!(
            e.kind(),
            SyntaxKind::NameExpr | SyntaxKind::MemberExpr | SyntaxKind::SelectExpr
        ) && matches!(
            self.resolve(env, e),
            Some(Res::Signal { ty, .. }) if !ty.unpacked.is_empty()
        )
    }

    /// The arguments of a call; `widths` are those of the formals.
    fn call_args(&mut self, env: &Env, e: &SyntaxNode, widths: &[u32], dflt: Span) -> Vec<Expr> {
        let Some(list) = ast::child(e, SyntaxKind::ArgList) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for a in list.children() {
            for x in ast::exprs(&a) {
                if matches!(self.lookup_expr(env, &x), Some(Sym::Type(_))) {
                    continue;
                }
                let width = widths.get(out.len()).copied().unwrap_or(0);
                out.push(self.lower_sized(env, &x, dflt, width));
            }
        }
        out
    }

    fn lower_ref(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Expr {
        let s = self.shape(env, e);
        let span = self.span_or(e, dflt);
        match self.target(env, e, dflt) {
            Some(Target::Bits {
                home: Home::Signal(sig),
                lsb,
                width,
                ..
            }) => Expr {
                kind: ExprKind::Signal { signal: sig, lsb },
                width,
                signed: s.signed,
                span,
            },
            Some(Target::Bits {
                home: Home::Local(name),
                lsb,
                width,
                root,
                ..
            }) => Expr {
                kind: if lsb == 0 && width == root {
                    ExprKind::Local(name)
                } else {
                    ExprKind::LocalBits { name, lsb }
                },
                width: if lsb == 0 && width == root {
                    s.width
                } else {
                    width
                },
                signed: s.signed,
                span,
            },
            Some(Target::Run { place, .. }) => Expr {
                signed: s.signed,
                span,
                ..place
            },
            Some(Target::Outside { ty }) => {
                let width = total_width(&ty).max(1);
                Expr {
                    kind: ExprKind::Const(LogicVec::xs(width)),
                    width,
                    signed: s.signed,
                    span,
                }
            }
            None => {
                let idx: Vec<Expr> = if e.kind() == SyntaxKind::SelectExpr {
                    ast::exprs(e)
                        .iter()
                        .skip(1)
                        .map(|x| self.lower_expr(env, x, dflt))
                        .collect()
                } else {
                    Vec::new()
                };
                Expr {
                    kind: ExprKind::Opaque(idx),
                    width: s.width,
                    signed: s.signed,
                    span,
                }
            }
        }
    }

    fn target(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Option<Target> {
        use SyntaxKind::*;
        match e.kind() {
            NameExpr => match self.resolve(env, e) {
                Some(Res::Signal { ty, id, .. }) => {
                    let home = match id {
                        Some(sig) => Home::Signal(sig),
                        None => Home::Local(ast::path_segments(e).pop()?),
                    };
                    let width = total_width(&ty);
                    Some(Target::Bits {
                        home,
                        width,
                        root: width,
                        ty,
                        lsb: 0,
                    })
                }
                // A parameter, for a select at a run-time position.
                _ => {
                    let ty = self.expr_ty(env, e)?;
                    let value = flatten(&self.try_const(env, e)?)?;
                    let width = total_width(&ty);
                    (value.width() == width).then(|| Target::Run {
                        place: Expr {
                            kind: ExprKind::Const(value),
                            width,
                            signed: false,
                            span: self.span_or(e, dflt),
                        },
                        ty,
                    })
                }
            },
            ParenExpr => {
                let inner = ast::exprs(e).into_iter().next()?;
                self.target(env, &inner, dflt)
            }
            MemberExpr => {
                let base = ast::exprs(e).into_iter().next()?;
                let name = ast::name_of(e)?;
                match self.target(env, &base, dflt) {
                    Some(Target::Bits {
                        home,
                        ty,
                        lsb,
                        width: _,
                        root,
                    }) => match ty.members.iter().find(|m| m.name == name) {
                        Some(m) if ty.unpacked.is_empty() => Some(Target::Bits {
                            home,
                            lsb: lsb.saturating_add(m.offset),
                            width: m.ty.width(),
                            ty: m.ty.clone(),
                            root,
                        }),
                        _ => None,
                    },
                    Some(Target::Run { place, ty }) => {
                        let m = ty.members.iter().find(|m| m.name == name)?;
                        if !ty.unpacked.is_empty() {
                            return None;
                        }
                        Some(Target::Run {
                            place: slice_expr(&place, m.offset, m.ty.width()),
                            ty: m.ty.clone(),
                        })
                    }
                    Some(Target::Outside { ty }) => {
                        let m = ty.members.iter().find(|m| m.name == name)?;
                        Some(Target::Outside { ty: m.ty.clone() })
                    }
                    None => match self.resolve(env, e)? {
                        Res::Signal {
                            ty, id: Some(sig), ..
                        } => {
                            let width = total_width(&ty);
                            Some(Target::Bits {
                                home: Home::Signal(sig),
                                width,
                                root: width,
                                ty,
                                lsb: 0,
                            })
                        }
                        _ => None,
                    },
                }
            }
            SelectExpr => {
                let sub = ast::exprs(e);
                let span = self.span_or(e, dflt);
                let base = self.target(env, sub.first()?, dflt)?;
                let ty = match &base {
                    Target::Bits { ty, .. } | Target::Run { ty, .. } | Target::Outside { ty } => ty,
                };
                let unpacked = !ty.unpacked.is_empty();
                let picked = self.pick(env, e, &sub, ty)?;
                let mk = |kind, width| Expr {
                    kind,
                    width,
                    signed: false,
                    span,
                };
                Some(match (base, picked) {
                    (Target::Outside { .. }, p) => Target::Outside { ty: p.into_ty() },
                    (_, Picked::Outside { ty }) => Target::Outside { ty },
                    (
                        Target::Bits {
                            home, lsb, root, ..
                        },
                        Picked::Fixed { lsb: at, width, ty },
                    ) => Target::Bits {
                        home,
                        ty,
                        lsb: lsb.saturating_add(at),
                        width,
                        root,
                    },
                    (
                        Target::Bits {
                            home,
                            lsb,
                            width: from,
                            root,
                            ..
                        },
                        Picked::Run {
                            index,
                            stride,
                            bias,
                            width,
                            ty,
                        },
                    ) => {
                        let index = Box::new(self.lower_expr(env, &index, dflt));
                        let kind = match home {
                            Home::Signal(signal) => ExprKind::Dynamic {
                                signal,
                                index,
                                stride,
                                bias: bias + i64::from(lsb),
                            },
                            Home::Local(name) => ExprKind::Select {
                                base: Box::new(if lsb == 0 && from == root {
                                    mk(ExprKind::Local(name), from)
                                } else {
                                    mk(ExprKind::LocalBits { name, lsb }, from)
                                }),
                                index,
                                stride,
                                bias,
                            },
                        };
                        Target::Run {
                            place: mk(kind, width),
                            ty,
                        }
                    }
                    (Target::Run { place, .. }, Picked::Fixed { lsb: at, width, ty }) => {
                        let place = match place.kind {
                            ExprKind::Dynamic {
                                signal,
                                index,
                                stride,
                                bias,
                            } if unpacked => mk(
                                ExprKind::Dynamic {
                                    signal,
                                    index,
                                    stride,
                                    bias: bias + i64::from(at),
                                },
                                width,
                            ),
                            _ => slice_expr(&place, at, width),
                        };
                        Target::Run { place, ty }
                    }
                    (
                        Target::Run { place, .. },
                        Picked::Run {
                            index,
                            stride,
                            bias,
                            width,
                            ty,
                        },
                    ) => {
                        let index = self.lower_expr(env, &index, dflt);
                        let size = place.width / width.max(1);
                        let kind = match place.kind {
                            ExprKind::Dynamic {
                                signal,
                                index: outer,
                                stride: outer_stride,
                                bias: outer_bias,
                            } if unpacked && outer_stride % stride == 0 => ExprKind::Dynamic {
                                signal,
                                index: Box::new(joined_index(
                                    *outer,
                                    index,
                                    outer_stride / stride,
                                    size,
                                )),
                                stride,
                                bias: outer_bias + bias,
                            },
                            _ => ExprKind::Select {
                                base: Box::new(place),
                                index: Box::new(index),
                                stride,
                                bias,
                            },
                        };
                        Target::Run {
                            place: mk(kind, width),
                            ty,
                        }
                    }
                })
            }
            _ => None,
        }
    }

    /// The bits select `e`, whose operands are `sub`, takes from a value of
    /// type `ty`; `None` when its bounds have no value.
    pub(crate) fn pick(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        sub: &[SyntaxNode],
        ty: &Ty,
    ) -> Option<Picked> {
        let elem = select_elem(ty);
        let ew = total_width(&elem);
        let ew64 = i64::from(ew);
        let (left, right) = ty.unpacked.first().copied().unwrap_or_else(|| ty.msb_lsb());
        let dir: i64 = if left >= right { 1 } else { -1 };
        let n = i64::from(crate::ty::dim_size((left, right)));
        let pos = |i: i64| {
            let k = if left >= right {
                left.saturating_sub(i)
            } else {
                i.saturating_sub(left)
            };
            (n - 1).saturating_sub(k)
        };
        let up = ast::has_token(e, SyntaxKind::PlusColon);
        let part = up || ast::has_token(e, SyntaxKind::MinusColon);
        let range = ast::has_token(e, SyntaxKind::Colon);
        let of = |count: i64| {
            if count == 1 && !range && !part {
                elem.clone()
            } else if ty.unpacked.is_empty() {
                let count = u32::try_from(count).unwrap_or(u32::MAX);
                Ty::logic(count.saturating_mul(ew), false)
            } else {
                let mut t = ty.clone();
                t.unpacked[0] = (0, count - 1);
                t
            }
        };
        let mut known = |x: Option<&SyntaxNode>| x.and_then(|x| self.eval_self(env, x).as_i64());
        let (lo, count) = if range {
            let (a, b) = (known(sub.get(1))?, known(sub.get(2))?);
            (
                pos(a).min(pos(b)),
                a.abs_diff(b)
                    .try_into()
                    .ok()
                    .and_then(|d: i64| d.checked_add(1))?,
            )
        } else {
            let count = if part { known(sub.get(2))? } else { 1 };
            let count = (1..=n).contains(&count).then_some(count)?;
            match known(sub.get(1)) {
                Some(i) => {
                    let last = match (part, up) {
                        (false, _) => i,
                        (_, true) => i.checked_add(count - 1)?,
                        (_, false) => i.checked_sub(count - 1)?,
                    };
                    (pos(i).min(pos(last)), count)
                }
                None => {
                    let low = match (up, dir) {
                        (true, -1) | (false, 1) => count - 1,
                        _ => 0,
                    };
                    return Some(Picked::Run {
                        index: sub.get(1)?.clone(),
                        stride: ew64 * dir,
                        bias: ew64 * (n - 1 - dir * left - low),
                        width: u32::try_from(count).ok()?.saturating_mul(ew),
                        ty: of(count),
                    });
                }
            }
        };
        if lo >= n || lo.checked_add(count)? <= 0 {
            return Some(Picked::Outside { ty: of(count) });
        }
        if lo < 0 || lo + count > n {
            return None;
        }
        Some(Picked::Fixed {
            lsb: u32::try_from(lo).ok()?.saturating_mul(ew),
            width: u32::try_from(count).ok()?.saturating_mul(ew),
            ty: of(count),
        })
    }

    /// Lowers the value of an assignment; a constant is sized to the
    /// targets, and an assignment pattern takes their type.
    fn lower_rhs(
        &mut self,
        env: &Env,
        l: &SyntaxNode,
        r: &SyntaxNode,
        lhs: &[Expr],
        dflt: Span,
    ) -> Expr {
        let width = lhs.iter().map(|e| e.width).fold(0, u32::saturating_add);
        if yields_pattern(r) {
            if let (1, Some(ty)) = (lhs.len(), self.expr_ty(env, l)) {
                return self.lower_to(env, r, &ty, dflt);
            }
        } else if width > 0
            && width <= verilox_const::MAX_WIDTH
            && matches!(self.try_const(env, r), Some(Value::Logic(_)))
        {
            if let Value::Logic(v) = self.eval_to(env, r, &Ty::logic(width, false)) {
                return Expr {
                    width: v.width(),
                    signed: v.is_signed(),
                    kind: ExprKind::Const(v),
                    span: self.span_or(r, dflt),
                };
            }
        }
        self.lower_sized(env, r, dflt, width)
    }

    /// An assignment pattern assigned to type `ty`: folded when every item
    /// is constant, otherwise one concatenation of its items.
    fn lower_typed_pattern(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        ty: &Ty,
        dflt: Span,
    ) -> Option<Expr> {
        if total_width(ty) <= verilox_const::MAX_WIDTH && self.pattern_is_const(env, e) {
            if let Some(v) = flatten(&self.eval_to(env, e, ty)) {
                return Some(Expr {
                    width: v.width(),
                    signed: v.is_signed(),
                    kind: ExprKind::Const(v),
                    span: self.span_or(e, dflt),
                });
            }
        }
        self.lower_pattern(env, e, ty, dflt)
    }

    /// Whether every value in a pattern is constant; member-name keys are
    /// not values.
    fn pattern_is_const(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        use SyntaxKind::*;
        let values: Vec<SyntaxNode> = e
            .descendants()
            .filter(|n| ast::is_expr(n.kind()) && n.kind() != AssignPatternExpr)
            .filter(|n| match n.parent() {
                Some(p) if p.kind() == PatternItem => {
                    ast::has_token(&p, KwDefault) || ast::exprs(&p).first() != Some(n)
                }
                Some(p) => !ast::is_expr(p.kind()) || p.kind() == AssignPatternExpr,
                None => false,
            })
            .collect();
        values.iter().all(|n| self.is_const(env, n))
    }

    /// LRM 10.9: an assignment pattern assigned to type `ty` as one
    /// concatenation, most significant first. Unpacked arrays put their
    /// leftmost element in the highest bits. `None` for unions.
    fn lower_pattern(&mut self, env: &Env, e: &SyntaxNode, ty: &Ty, dflt: Span) -> Option<Expr> {
        let span = self.span_or(e, dflt);
        let items = self.pattern_items(env, e);
        let only_default = items.positional.is_empty() && items.keyed.is_empty();
        let mut parts = Vec::new();
        if let Some(&(l, r)) = ty.unpacked.first() {
            let elem = select_elem(ty);
            let n = dim_size((l, r)).min(1 << 16);
            if let (true, Some(d)) = (only_default, &items.default) {
                let one = self.lower_to(env, d, &elem, dflt);
                parts.push(replicate(one, n, span));
            } else {
                let mut slots: Vec<Option<SyntaxNode>> = vec![None; n as usize];
                for (slot, x) in slots.iter_mut().zip(&items.positional) {
                    *slot = Some(x.clone());
                }
                for (k, x) in &items.keyed {
                    let Some(i) = self.eval_self(env, k).as_i64() else {
                        continue;
                    };
                    let off = if l <= r { i - l } else { l - i };
                    if let Some(slot) = usize::try_from(off).ok().and_then(|o| slots.get_mut(o)) {
                        *slot = Some(x.clone());
                    }
                }
                for slot in slots {
                    parts.push(match slot.or_else(|| items.default.clone()) {
                        Some(x) => self.lower_to(env, &x, &elem, dflt),
                        None => unset(&elem, span),
                    });
                }
            }
        } else if ty.packed.is_empty() && !ty.members.is_empty() {
            if ty.base == Base::Union {
                return None;
            }
            let mut members: Vec<_> = ty.members.iter().enumerate().collect();
            members.sort_by_key(|(_, m)| std::cmp::Reverse(m.offset));
            for (k, m) in members {
                let by_name = items.keyed.iter().find(|(key, _)| {
                    key.kind() == SyntaxKind::NameExpr
                        && ast::path_segments(key).as_slice() == [m.name.clone()]
                });
                let src = by_name
                    .map(|(_, v)| v.clone())
                    .or_else(|| items.positional.get(k).cloned())
                    .or_else(|| items.default.clone());
                parts.push(match src {
                    Some(x) => self.lower_to(env, &x, &m.ty, dflt),
                    None => unset(&m.ty, span),
                });
            }
        } else {
            let elem = if ty.packed.is_empty() {
                Ty::logic(1, false)
            } else {
                select_elem(ty)
            };
            let ew = elem.width().max(1);
            let width = ty.width().max(1);
            if !width.is_multiple_of(ew) {
                return None;
            }
            let n = width / ew;
            if let (true, Some(d)) = (only_default, &items.default) {
                let one = self.lower_to(env, d, &elem, dflt);
                parts.push(replicate(one, n, span));
            } else {
                let (msb, lsb) = ty.msb_lsb();
                let mut keys = Vec::new();
                for (k, x) in &items.keyed {
                    if let Some(i) = self.eval_self(env, k).as_i64() {
                        keys.push((i, x.clone()));
                    }
                }
                for k in 0..n {
                    let idx = if msb >= lsb {
                        msb - i64::from(k)
                    } else {
                        msb + i64::from(k)
                    };
                    let src = keys
                        .iter()
                        .find(|(i, _)| *i == idx)
                        .map(|(_, x)| x.clone())
                        .or_else(|| items.positional.get(k as usize).cloned())
                        .or_else(|| items.default.clone());
                    parts.push(match src {
                        Some(x) => self.lower_to(env, &x, &elem, dflt),
                        None => unset(&elem, span),
                    });
                }
            }
        }
        let width = parts.iter().map(|p| p.width).fold(0, u32::saturating_add);
        if width != total_width(ty) {
            return None;
        }
        let kind = match <[Expr; 1]>::try_from(parts) {
            Ok([one]) => one.kind,
            Err(parts) => ExprKind::Concat(parts),
        };
        Some(Expr {
            kind,
            width,
            signed: ty.signed && ty.unpacked.is_empty(),
            span,
        })
    }

    /// A value converted to type `ty` as an assignment converts it; an
    /// assignment pattern, also one in a `?:` branch, takes the type
    /// (LRM 10.9).
    fn lower_to(&mut self, env: &Env, x: &SyntaxNode, ty: &Ty, dflt: Span) -> Expr {
        let width = total_width(ty).max(1);
        match x.kind() {
            SyntaxKind::AssignPatternExpr => {
                return match self.lower_typed_pattern(env, x, ty, dflt) {
                    Some(e) => e,
                    None => self.opaque(env, x, dflt),
                };
            }
            SyntaxKind::ParenExpr | SyntaxKind::ConditionalExpr if yields_pattern(x) => {
                match ast::exprs(x).as_slice() {
                    [inner] => return self.lower_to(env, inner, ty, dflt),
                    [c, a, b] => {
                        let c = self.lower_expr(env, c, dflt);
                        let a = self.lower_to(env, a, ty, dflt);
                        let b = self.lower_to(env, b, ty, dflt);
                        return Expr {
                            width,
                            signed: ty.signed && ty.unpacked.is_empty(),
                            span: self.span_or(x, dflt),
                            kind: ExprKind::Cond(Box::new(c), Box::new(a), Box::new(b)),
                        };
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if self.is_const(env, x) {
            if let Some(v) = flatten(&self.eval_to(env, x, ty)).filter(|v| v.width() == width) {
                return Expr {
                    width,
                    signed: v.is_signed(),
                    kind: ExprKind::Const(v),
                    span: self.span_or(x, dflt),
                };
            }
        }
        let e = resize_expr(self.lower_sized(env, x, dflt, width), width);
        if ty.unpacked.is_empty() {
            with_sign(e, ty.signed)
        } else {
            e
        }
    }

    fn lower_lhs(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Vec<Expr> {
        match e.kind() {
            SyntaxKind::ConcatExpr | SyntaxKind::ParenExpr => ast::exprs(e)
                .iter()
                .flat_map(|x| self.lower_lhs(env, x, dflt))
                .collect(),
            _ => vec![self.lower_expr(env, e, dflt)],
        }
    }

    /// Lowers a continuous assignment, net declaration assignment, gate or
    /// procedural block of the current instance.
    pub(crate) fn lower_item(&mut self, env: &Env, node: &SyntaxNode) -> Vec<Process> {
        use SyntaxKind::*;
        let Some(cur) = self.current() else {
            return Vec::new();
        };
        self.cur_unit = self.lib.unit_of(node);
        let dflt = self.span_or_own(node, cur);
        let scope = env.scope_name();
        let continuous = |body: Stmt, span: Span| Process {
            kind: ProcessKind::Continuous,
            events: Vec::new(),
            body,
            scope: scope.clone(),
            span,
        };
        match node.kind() {
            ContinuousAssign => ast::children(node, AssignItem)
                .filter_map(|ai| {
                    let ex = ast::exprs(&ai);
                    let (l, r) = (ex.first()?, ex.get(1)?);
                    let span = self.span_or(&ai, dflt);
                    let lhs = self.lower_lhs(env, l, span);
                    let rhs = self.lower_rhs(env, l, r, &lhs, span);
                    Some(continuous(
                        Stmt::Assign {
                            lhs,
                            rhs,
                            blocking: true,
                            span,
                        },
                        span,
                    ))
                })
                .collect(),
            Declarator => {
                let (Some(name), Some(r)) =
                    (ast::name_of(node), ast::exprs(node).into_iter().last())
                else {
                    return Vec::new();
                };
                let Some(Sym::Signal {
                    ty, id: Some(sig), ..
                }) = self.lookup(env, &name)
                else {
                    return Vec::new();
                };
                let lhs = vec![Expr {
                    kind: ExprKind::Signal {
                        signal: sig,
                        lsb: 0,
                    },
                    width: total_width(&ty),
                    signed: ty.signed,
                    span: dflt,
                }];
                let rhs = if yields_pattern(&r) {
                    self.lower_to(env, &r, &ty, dflt)
                } else {
                    self.lower_sized(env, &r, dflt, total_width(&ty))
                };
                vec![continuous(
                    Stmt::Assign {
                        lhs,
                        rhs,
                        blocking: true,
                        span: dflt,
                    },
                    dflt,
                )]
            }
            GateInstantiation => self.lower_gates(env, node, dflt, &scope),
            AlwaysConstruct | InitialConstruct | FinalConstruct => {
                let kind = match ast::first_token(node).map(|t| t.kind()) {
                    Some(KwAlwaysComb) => ProcessKind::AlwaysComb,
                    Some(KwAlwaysFf) => ProcessKind::AlwaysFf,
                    Some(KwAlwaysLatch) => ProcessKind::AlwaysLatch,
                    Some(KwInitial) => ProcessKind::Initial,
                    Some(KwFinal) => ProcessKind::Final,
                    _ => ProcessKind::Always,
                };
                let Some(mut stmt) = node.children().find(|c| c.kind() != Attribute) else {
                    return Vec::new();
                };
                let mut events = Vec::new();
                if stmt.kind() == TimingStmt {
                    if let Some(ec) = ast::child(&stmt, EventControl) {
                        events = self.lower_events(env, &ec, dflt);
                        if let Some(inner) = stmt
                            .children()
                            .find(|c| !matches!(c.kind(), EventControl | DelayControl))
                        {
                            stmt = inner;
                        }
                    }
                }
                let mut e = env.clone();
                let body = self.lower_stmt(&mut e, &stmt, dflt);
                vec![Process {
                    kind,
                    events,
                    body,
                    scope,
                    span: dflt,
                }]
            }
            _ => Vec::new(),
        }
    }

    fn lower_events(&mut self, env: &Env, ec: &SyntaxNode, dflt: Span) -> Vec<Event> {
        let mut out = Vec::new();
        for ev in ast::children(ec, SyntaxKind::EventExpr) {
            let edge = if ast::has_token(&ev, SyntaxKind::KwPosedge) {
                Edge::Pos
            } else if ast::has_token(&ev, SyntaxKind::KwNegedge) {
                Edge::Neg
            } else if ast::has_token(&ev, SyntaxKind::KwEdge) {
                Edge::Both
            } else {
                Edge::Any
            };
            if let Some(x) = ast::exprs(&ev).first() {
                let expr = self.lower_expr(env, x, dflt);
                out.push(Event { edge, expr });
            }
        }
        for x in ast::exprs(ec) {
            let expr = self.lower_expr(env, &x, dflt);
            out.push(Event {
                edge: Edge::Any,
                expr,
            });
        }
        out
    }

    fn lower_gates(
        &mut self,
        env: &Env,
        node: &SyntaxNode,
        dflt: Span,
        scope: &str,
    ) -> Vec<Process> {
        use SyntaxKind::*;
        let Some(kw) = ast::first_token(node).map(|t| t.kind()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for gi in ast::children(node, GateInstance) {
            let span = self.span_or(&gi, dflt);
            let args: Vec<SyntaxNode> = match ast::child(&gi, ArgList) {
                Some(l) => l.children().flat_map(|a| ast::exprs(&a)).collect(),
                None => ast::exprs(&gi),
            };
            let lowered: Vec<Expr> = args.iter().map(|a| self.lower_expr(env, a, span)).collect();
            let (outs, ins): (Vec<Expr>, Vec<Expr>) = match kw {
                KwBuf | KwNot => match lowered.split_last() {
                    Some((i, o)) => (o.to_vec(), vec![i.clone()]),
                    None => continue,
                },
                _ => match lowered.split_first() {
                    Some((o, i)) => (vec![o.clone()], i.to_vec()),
                    None => continue,
                },
            };
            let Some(first) = ins.first().cloned() else {
                continue;
            };
            let op = match kw {
                KwAnd | KwNand => Some(BinaryOp::And),
                KwOr | KwNor => Some(BinaryOp::Or),
                KwXor | KwXnor => Some(BinaryOp::Xor),
                _ => None,
            };
            let mut value = match op {
                Some(op) => ins.iter().skip(1).fold(first, |acc, x| Expr {
                    width: 1,
                    signed: false,
                    span,
                    kind: ExprKind::Binary(op, Box::new(acc), Box::new(x.clone())),
                }),
                None if matches!(kw, KwBuf | KwNot) => first,
                None => Expr {
                    kind: ExprKind::Opaque(ins.clone()),
                    width: 1,
                    signed: false,
                    span,
                },
            };
            if matches!(kw, KwNand | KwNor | KwXnor | KwNot) {
                value = Expr {
                    width: 1,
                    signed: false,
                    span,
                    kind: ExprKind::Unary(UnaryOp::Not, Box::new(value)),
                };
            }
            for o in outs {
                out.push(Process {
                    kind: ProcessKind::Continuous,
                    events: Vec::new(),
                    body: Stmt::Assign {
                        lhs: vec![o],
                        rhs: value.clone(),
                        blocking: true,
                        span,
                    },
                    scope: scope.to_string(),
                    span,
                });
            }
        }
        out
    }

    /// The items of a block or function body: declarations go into the
    /// innermost local frame, initializers and statements are lowered.
    fn block_items(&mut self, env: &mut Env, items: &[SyntaxNode], span: Span) -> Vec<Stmt> {
        use SyntaxKind::*;
        let mut out: Vec<Stmt> = Vec::new();
        for c in items {
            let raised = self.jumps.raised.clone();
            let first = out.len();
            match c.kind() {
                DataDecl => {
                    self.local_decl(env, c);
                    for d in ast::children(c, Declarator) {
                        let (Some(n), Some(init)) =
                            (ast::name_of(&d), ast::exprs(&d).into_iter().last())
                        else {
                            continue;
                        };
                        let Some(Sym::Signal { ty, .. }) = self.lookup(env, &n) else {
                            continue;
                        };
                        let rhs = self.lower_to(env, &init, &ty, span);
                        out.push(Stmt::Assign {
                            lhs: vec![Expr {
                                width: total_width(&ty).max(1),
                                signed: ty.signed,
                                span,
                                kind: ExprKind::Local(n),
                            }],
                            rhs,
                            blocking: true,
                            span,
                        });
                    }
                }
                ParamDecl => self.local_param(env, c),
                TypedefDecl => self.local_typedef(env, c),
                Name | EndLabel | Attribute => {}
                _ => out.push(self.lower_stmt(env, c, span)),
            }
            if !raised.is_empty() {
                let skipped = out.split_off(first).into_iter();
                out.extend(skipped.map(|s| guarded(s, &raised, span)));
            }
        }
        out
    }

    /// Lowers the function a call names into the current instance's
    /// `functions`, once, and returns the name its calls use: the name as
    /// written, numbered when another function of the instance has it.
    fn record_function(&mut self, env: &Env, e: &SyntaxNode, name: &str) -> Option<String> {
        let cur = self.current()?;
        let (node, frames) = self.call_target(env, e)?;
        let general = self.lowered_function(&node, frames.clone(), Vec::new(), name, cur)?;
        let functions = &self.instances[cur].functions;
        let body = functions
            .iter()
            .find(|f| f.name == general)
            .map(|f| &f.body);
        if !body.is_some_and(has_loop) {
            return Some(general);
        }
        let def_env = Env {
            frames: frames.clone(),
            ..Env::default()
        };
        let formals = self.function_formals(&def_env, &node);
        let actuals = self.sys_args(e);
        let mut known = Vec::new();
        for ((formal, ty), x) in formals.into_iter().zip(&actuals) {
            if assigns(&node, &formal) || self.try_const(env, x).is_none() {
                continue;
            }
            let value = self.eval_to(env, x, &ty);
            known.push((formal, ty, value));
        }
        if known.is_empty() {
            return Some(general);
        }
        self.lowered_function(&node, frames, known, name, cur)
    }

    /// The name of a function lowered into instance `cur`, with the formals
    /// in `known` replaced by values: a loop whose bound is an argument
    /// unrolls only for a known one.
    fn lowered_function(
        &mut self,
        node: &SyntaxNode,
        frames: Vec<FrameId>,
        known: Vec<(String, Ty, Value)>,
        name: &str,
        cur: InstanceId,
    ) -> Option<String> {
        let values: Vec<String> = known
            .iter()
            .map(|(n, _, v)| format!("{n}={}", v.display()))
            .collect();
        let id = (cur, node.clone(), values.join(","));
        if let Some(key) = self.lowered_fns.get(&id) {
            return Some(key.clone());
        }
        let mut key = name.to_string();
        let mut n = 1;
        while self
            .lowered_fns
            .iter()
            .any(|((i, ..), k)| *i == cur && *k == key)
        {
            n += 1;
            key = format!("{name}#{n}");
        }
        self.lowered_fns.insert(id, key.clone());
        let f = self.lower_function(node, frames, known, &key, cur)?;
        self.instances[cur].functions.push(f);
        Some(key)
    }

    fn lower_function(
        &mut self,
        f: &SyntaxNode,
        frames: Vec<FrameId>,
        known: Vec<(String, Ty, Value)>,
        key: &str,
        cur: InstanceId,
    ) -> Option<Function> {
        use SyntaxKind::*;
        let result = ast::name_of(f)?;
        let ret = self.function_return_ty(&frames, f);
        let def_env = Env {
            frames,
            ..Env::default()
        };
        let formals = self.function_formals(&def_env, f);
        let mut frame = Frame::default();
        for (n, ty) in &formals {
            frame.names.insert(
                n.clone(),
                Sym::Signal {
                    ty: ty.clone(),
                    id: None,
                },
            );
        }
        for (n, ty, value) in known {
            let ty = Rc::new(ty);
            frame.names.insert(n, Sym::Const { value, ty });
        }
        frame.names.insert(
            result.clone(),
            Sym::Signal {
                ty: ret.clone(),
                id: None,
            },
        );
        let mut env = Env {
            locals: vec![frame],
            ..def_env
        };
        let saved_unit = self.cur_unit;
        self.cur_unit = self.lib.unit_of(f);
        let saved_ret = self.fn_result.replace(ret.clone());
        let saved_jumps = std::mem::take(&mut self.jumps);
        let span = self.span_or_own(f, cur);
        let items: Vec<SyntaxNode> = f
            .children()
            .filter(|c| {
                !matches!(
                    c.kind(),
                    DataType | Name | TfPortList | PortDecl | EndLabel | Attribute
                )
            })
            .collect();
        let body = Stmt::Block(self.block_items(&mut env, &items, span));
        self.cur_unit = saved_unit;
        self.fn_result = saved_ret;
        self.jumps = saved_jumps;
        Some(Function {
            name: key.to_string(),
            result,
            args: formals
                .iter()
                .map(|(n, ty)| FunctionArg {
                    name: n.clone(),
                    width: total_width(ty).max(1),
                    signed: ty.signed,
                })
                .collect(),
            width: total_width(&ret).max(1),
            signed: ret.signed,
            body,
            span,
        })
    }

    fn lower_stmt(&mut self, env: &mut Env, s: &SyntaxNode, dflt: Span) -> Stmt {
        use SyntaxKind::*;
        let span = self.span_or(s, dflt);
        match s.kind() {
            SeqBlock | ParBlock => {
                env.locals.push(Frame::default());
                let items: Vec<SyntaxNode> = s.children().collect();
                let name = ast::name_of(s);
                if let Some(name) = &name {
                    self.enter_jump(Some(name.clone()));
                }
                let mut out = self.block_items(env, &items, span);
                if name.is_some() {
                    if let Some((stop, _)) = self.leave_jump() {
                        out.insert(0, set_flag(&stop, false, span));
                    }
                }
                env.locals.pop();
                Stmt::Block(out)
            }
            BreakStmt | ContinueStmt => {
                let around = self.jumps.targets.iter().rev();
                let around = around.map(|t| (t.block.is_none(), &t.stop, &t.next));
                let found = around.into_iter().find(|(is_loop, ..)| *is_loop);
                let name = found
                    .map(|(_, stop, next)| if s.kind() == BreakStmt { stop } else { next }.clone());
                self.jump(name, span)
            }
            DisableStmt => {
                let block = ast::exprs(s).first().map(ast::path_segments);
                let name = block.and_then(|mut b| b.pop()).and_then(|block| {
                    let mut around = self.jumps.targets.iter().rev();
                    let target = around.find(|t| t.block.as_ref() == Some(&block))?;
                    Some(target.stop.clone())
                });
                match name {
                    Some(name) => self.jump(Some(name), span),
                    None => Stmt::Call("disable".into(), Vec::new()),
                }
            }
            ReturnStmt => {
                let value =
                    ast::exprs(s)
                        .into_iter()
                        .next()
                        .map(|x| match self.fn_result.clone() {
                            Some(ty) if yields_pattern(&x) => self.lower_to(env, &x, &ty, span),
                            ty => {
                                let width = ty.as_ref().map_or(0, total_width);
                                self.lower_sized(env, &x, span, width)
                            }
                        });
                Stmt::Return(value)
            }
            AssignStmt | ProcAssignStmt => {
                let ex = ast::exprs(s);
                let (Some(l), Some(r)) = (ex.first(), ex.last()) else {
                    return Stmt::Null;
                };
                if ex.len() < 2 {
                    return Stmt::Null;
                }
                let op = ast::tokens(s)
                    .map(|t| t.kind())
                    .find(|k| is_assign_op(*k))
                    .unwrap_or(Eq);
                let lhs = self.lower_lhs(env, l, span);
                let mut rhs = if matches!(op, Eq | Le) {
                    self.lower_rhs(env, l, r, &lhs, span)
                } else {
                    let width = lhs.iter().map(|e| e.width).fold(0, u32::saturating_add);
                    self.lower_sized(env, r, span, width)
                };
                if let (false, Some(bop)) = (matches!(op, Eq | Le), binary_op(op)) {
                    let cur = self.lower_expr(env, l, span);
                    let shift = matches!(op, ShlEq | ShrEq | AShlEq | AShrEq);
                    rhs = Expr {
                        width: cur.width,
                        signed: cur.signed && (shift || rhs.signed),
                        span,
                        kind: ExprKind::Binary(bop, Box::new(cur), Box::new(rhs)),
                    };
                }
                Stmt::Assign {
                    lhs,
                    rhs,
                    blocking: op != Le,
                    span,
                }
            }
            ExprStmt => match ast::exprs(s).first() {
                Some(x) => self.lower_expr_stmt(env, x, span),
                None => Stmt::Null,
            },
            IfStmt => {
                let cond = ast::exprs(s).into_iter().next();
                let branches: Vec<SyntaxNode> = s
                    .children()
                    .filter(|c| !ast::is_expr(c.kind()) && c.kind() != Attribute)
                    .collect();
                let Some(cond) = cond else { return Stmt::Null };
                let cond = self.lower_expr(env, &cond, span);
                let then = match branches.first() {
                    Some(b) => self.lower_stmt(env, b, span),
                    None => Stmt::Null,
                };
                let els = branches
                    .get(1)
                    .map(|b| Box::new(self.lower_stmt(env, b, span)));
                Stmt::If {
                    cond,
                    then_branch: Box::new(then),
                    else_branch: els,
                    qualifier: qualifier(s),
                }
            }
            CaseStmt => {
                let kind = if ast::has_token(s, KwInside) {
                    CaseKind::Inside
                } else if ast::has_token(s, KwCasez) {
                    CaseKind::Casez
                } else if ast::has_token(s, KwCasex) {
                    CaseKind::Casex
                } else {
                    CaseKind::Case
                };
                let Some(selector) = ast::exprs(s).into_iter().next() else {
                    return Stmt::Null;
                };
                let sel = self.lower_expr(env, &selector, span);
                // Conditions of the items when some label is a range.
                let mut ranges = Vec::new();
                let has_range = kind == CaseKind::Inside
                    && ast::children(s, CaseItem)
                        .flat_map(|i| ast::exprs(&i))
                        .any(|x| x.kind() == RangeExpr);
                let mut items = Vec::new();
                let mut default = None;
                for item in ast::children(s, CaseItem) {
                    let body = match item
                        .children()
                        .filter(|c| !ast::is_expr(c.kind()) && c.kind() != Attribute)
                        .last()
                    {
                        Some(b) => self.lower_stmt(env, &b, span),
                        None => Stmt::Null,
                    };
                    if ast::has_token(&item, KwDefault) {
                        default = Some(Box::new(body));
                        continue;
                    }
                    if has_range {
                        let mut set = vec![selector.clone()];
                        set.extend(ast::exprs(&item));
                        let cond = self
                            .lower_inside(env, &set, span, span)
                            .unwrap_or_else(|| self.opaque(env, &item, span));
                        ranges.push((cond, body));
                        continue;
                    }
                    let labels = ast::exprs(&item)
                        .iter()
                        .map(|x| self.lower_sized(env, x, span, sel.width))
                        .collect();
                    items.push(crate::ir::CaseItem { labels, body });
                }
                let q = qualifier(s);
                if has_range {
                    let chain = ranges.into_iter().enumerate().rev();
                    let chain = chain.fold(default, |rest, (i, (cond, body))| {
                        Some(Box::new(Stmt::If {
                            cond,
                            then_branch: Box::new(body),
                            else_branch: rest,
                            qualifier: if i == 0 { q } else { Qualifier::None },
                        }))
                    });
                    return chain.map_or(Stmt::Null, |s| *s);
                }
                let attrs: Vec<String> =
                    std::iter::successors(s.prev_sibling(), |n| n.prev_sibling())
                        .take_while(|n| n.kind() == Attribute)
                        .map(|n| ast::text(&n))
                        .collect();
                let attr = |name: &str| attrs.iter().any(|a| a.contains(name));
                Stmt::Case {
                    selector: sel,
                    items,
                    default,
                    kind,
                    qualifier: q,
                    full: attr("full_case") || matches!(q, Qualifier::Unique | Qualifier::Priority),
                    parallel: attr("parallel_case")
                        || matches!(q, Qualifier::Unique | Qualifier::Unique0),
                }
            }
            ForStmt => self.lower_for(env, s, span),
            ForeachStmt | WhileStmt | DoWhileStmt | RepeatStmt | ForeverStmt => {
                self.enter_jump(None);
                env.locals.push(Frame::default());
                if let Some(v) = ast::child(s, ForeachVars) {
                    for n in v.children().skip(1) {
                        if let Some(name) =
                            ast::name_text(&n).or_else(|| ast::path_segments(&n).pop())
                        {
                            if let Some(f) = env.locals.last_mut() {
                                f.names.insert(
                                    name,
                                    Sym::Signal {
                                        ty: Ty::int(),
                                        id: None,
                                    },
                                );
                            }
                        }
                    }
                }
                let body = match s
                    .children()
                    .filter(|c| !ast::is_expr(c.kind()) && c.kind() != ForeachVars)
                    .last()
                {
                    Some(b) => self.lower_stmt(env, &b, span),
                    None => Stmt::Null,
                };
                env.locals.pop();
                self.leave_jump();
                Stmt::Loop(Box::new(body))
            }
            TimingStmt | LabeledStmt | WaitStmt => {
                match s
                    .children()
                    .filter(|c| {
                        !ast::is_expr(c.kind())
                            && !matches!(c.kind(), EventControl | DelayControl | Name | Attribute)
                    })
                    .last()
                {
                    Some(b) => self.lower_stmt(env, &b, span),
                    None => Stmt::Null,
                }
            }
            _ => Stmt::Null,
        }
    }

    fn lower_expr_stmt(&mut self, env: &mut Env, x: &SyntaxNode, span: Span) -> Stmt {
        match x.kind() {
            SyntaxKind::IncDecExpr => {
                let Some(t) = ast::exprs(x).into_iter().next() else {
                    return Stmt::Null;
                };
                let lhs = self.lower_lhs(env, &t, span);
                let cur = self.lower_expr(env, &t, span);
                let op = if ast::has_token(x, SyntaxKind::PlusPlus) {
                    BinaryOp::Add
                } else {
                    BinaryOp::Sub
                };
                let one = Expr {
                    kind: ExprKind::Const(LogicVec::from_u64(cur.width.max(1), 1, false)),
                    width: cur.width.max(1),
                    signed: false,
                    span,
                };
                Stmt::Assign {
                    lhs,
                    rhs: Expr {
                        width: cur.width,
                        signed: cur.signed,
                        span,
                        kind: ExprKind::Binary(op, Box::new(cur), Box::new(one)),
                    },
                    blocking: true,
                    span,
                }
            }
            SyntaxKind::AssignExpr => {
                let ex = ast::exprs(x);
                let (Some(l), Some(r)) = (ex.first(), ex.get(1)) else {
                    return Stmt::Null;
                };
                let lhs = self.lower_lhs(env, l, span);
                let rhs = self.lower_rhs(env, l, r, &lhs, span);
                Stmt::Assign {
                    lhs,
                    rhs,
                    blocking: true,
                    span,
                }
            }
            SyntaxKind::CallExpr | SyntaxKind::SystemCallExpr => {
                match self.lower_expr(env, x, span).kind {
                    ExprKind::Call(name, args) => Stmt::Call(name, args),
                    _ => Stmt::Null,
                }
            }
            _ => Stmt::Null,
        }
    }

    /// Unrolls a `for` loop whose bounds are constant; other loops keep
    /// their body once.
    fn enter_jump(&mut self, block: Option<String>) {
        let n = self.jumps.count;
        self.jumps.count += 1;
        self.jumps.targets.push(JumpTarget {
            block,
            stop: format!("$stop{n}"),
            next: format!("$next{n}"),
        });
    }

    /// Ends a loop or named block; its flags when something in it sets the
    /// one that ends it.
    fn leave_jump(&mut self) -> Option<(String, String)> {
        let target = self.jumps.targets.pop()?;
        let used = self.jumps.raised.contains(&target.stop);
        let own = |r: &String| *r == target.stop || *r == target.next;
        self.jumps.raised.retain(|r| !own(r));
        used.then_some((target.stop, target.next))
    }

    fn jump(&mut self, name: Option<String>, span: Span) -> Stmt {
        let Some(name) = name else {
            return Stmt::Null;
        };
        if !self.jumps.raised.contains(&name) {
            self.jumps.raised.push(name.clone());
        }
        set_flag(&name, true, span)
    }

    fn lower_for(&mut self, env: &mut Env, s: &SyntaxNode, span: Span) -> Stmt {
        use SyntaxKind::*;
        let outermost = self.unroll_left.is_none();
        if outermost {
            self.unroll_left = Some(UNROLL_NODES);
        }
        // Variables declared outside the loop keep their value after it.
        let mut outer = Vec::new();
        for init in ast::children(s, ForInit) {
            let target = ast::exprs(&init).into_iter().next();
            let Some(target) = target.filter(|_| ast::child(&init, DataType).is_none()) else {
                continue;
            };
            let Some(name) = ast::path_segments(&target).pop() else {
                continue;
            };
            let local = matches!(
                self.resolve(env, &target),
                Some(Res::Signal { id: None, .. })
            );
            if local || read_after(s, &name) {
                outer.push((name, self.lower_lhs(env, &target, span)));
            }
        }
        let keep = |env: &Env| -> Vec<Stmt> {
            let value = |name: &str| {
                let found = env.locals.iter().rev().find_map(|f| f.names.get(name));
                match found {
                    Some(Sym::Const {
                        value: Value::Logic(v),
                        ..
                    }) => Some(v.clone()),
                    _ => None,
                }
            };
            let assign = |(name, lhs): &(String, Vec<Expr>)| {
                let v = value(name)?;
                Some(Stmt::Assign {
                    lhs: lhs.clone(),
                    rhs: Expr {
                        width: v.width(),
                        signed: v.is_signed(),
                        kind: ExprKind::Const(v),
                        span,
                    },
                    blocking: true,
                    span,
                })
            };
            outer.iter().filter_map(assign).collect()
        };
        let before_loop = self.jumps.raised.clone();
        self.enter_jump(None);
        env.locals.push(Frame::default());
        let mut vars = Vec::new();
        for init in ast::children(s, ForInit) {
            let sub = ast::exprs(&init);
            let (name, value, ty) = if let Some(dt) = ast::child(&init, DataType) {
                let ty = self.resolve_type(env, &dt);
                let Some(v) = sub.first() else { continue };
                (ast::name_of(&init), self.eval_to(env, v, &ty), ty)
            } else {
                let (Some(l), Some(r)) = (sub.first(), sub.get(1)) else {
                    continue;
                };
                (
                    ast::path_segments(l).pop(),
                    self.eval_self(env, r),
                    Ty::integer(),
                )
            };
            if let (Some(n), Some(f)) = (name, env.locals.last_mut()) {
                vars.push(n.clone());
                f.names.insert(
                    n,
                    Sym::Const {
                        value,
                        ty: Rc::new(ty),
                    },
                );
            }
        }
        let cond = s
            .children()
            .find(|c| ast::is_expr(c.kind()) && !matches!(c.kind(), IncDecExpr | AssignExpr));
        let steps: Vec<SyntaxNode> = s
            .children()
            .filter(|c| matches!(c.kind(), IncDecExpr | AssignExpr))
            .collect();
        let body = s
            .children()
            .filter(|c| !ast::is_expr(c.kind()) && c.kind() != ForInit)
            .last();
        let size = s.descendants().count();
        let mut unrolled = Vec::new();
        let mut ok = false;
        for _ in 0..UNROLL_LIMIT {
            let go = match &cond {
                Some(c) => truth(&self.eval_self(env, c)),
                None => None,
            };
            match go {
                Some(true) => {}
                Some(false) => {
                    ok = true;
                    break;
                }
                None => break,
            }
            match self.unroll_left.as_mut() {
                Some(n) if *n >= size => *n -= size,
                _ => break,
            }
            if let Some(b) = &body {
                // Jumps out of this iteration end with it, those out of the
                // loop skip the ones after it.
                let next = self.jumps.targets.last().map(|t| t.next.clone());
                let raised = self.jumps.raised.clone();
                let stopped = &raised[before_loop.len().min(raised.len())..];
                let lowered = self.lower_stmt(env, b, span);
                let continues = next.filter(|n| self.jumps.raised.contains(n));
                let mut iteration = keep(env);
                if let Some(next) = continues {
                    self.jumps.raised.retain(|r| *r != next);
                    iteration.push(set_flag(&next, false, span));
                }
                let iteration = match iteration.is_empty() {
                    true => lowered,
                    false => {
                        iteration.push(lowered);
                        Stmt::Block(iteration)
                    }
                };
                unrolled.push(guarded(iteration, stopped, span));
            }
            let before = local_consts(env);
            for st in &steps {
                self.step(env, st);
            }
            // Nothing changed, so the condition holds forever.
            if local_consts(env) == before {
                break;
            }
        }
        let raised = self.jumps.raised.clone();
        let stopped = &raised[before_loop.len().min(raised.len())..];
        for s in keep(env) {
            unrolled.push(guarded(s, stopped, span));
        }
        if let Some((stop, _)) = self.leave_jump() {
            unrolled.insert(0, set_flag(&stop, false, span));
        }
        let result = if ok {
            Stmt::Block(unrolled)
        } else {
            if let Some(f) = env.locals.last_mut() {
                for v in &vars {
                    f.names.insert(
                        v.clone(),
                        Sym::Signal {
                            ty: Ty::int(),
                            id: None,
                        },
                    );
                }
            }
            match &body {
                Some(b) => Stmt::Loop(Box::new(self.lower_stmt(env, b, span))),
                None => Stmt::Null,
            }
        };
        env.locals.pop();
        if outermost {
            self.unroll_left = None;
        }
        result
    }

    /// Records the port connections of child instances `ids`, lowered in
    /// the parent.
    pub(crate) fn lower_connections(
        &mut self,
        env: &Env,
        conns: &std::collections::HashMap<String, Conn>,
        ids: &[InstanceId],
    ) {
        let Some(&first) = ids.first() else { return };
        let dflt = self.instances[first].span;
        self.cur_unit = conns
            .values()
            .find_map(|c| c.expr.as_ref())
            .and_then(|x| self.lib.unit_of(x));
        let ports = self.instances[first].ports.clone();
        let mut list = Vec::new();
        for p in &ports {
            let conn = conns.get(&p.name);
            let span = conn.and_then(|c| c.span).unwrap_or(dflt);
            let expr = match conn {
                Some(Conn { expr: Some(x), .. }) => {
                    let width = p.ty.as_ref().map_or(0, total_width);
                    Some(self.lower_sized(env, x, span, width))
                }
                Some(Conn {
                    expr: None,
                    implicit: true,
                    ..
                }) => match self.lookup(env, &p.name) {
                    Some(Sym::Signal {
                        ty, id: Some(sig), ..
                    }) => Some(Expr {
                        kind: ExprKind::Signal {
                            signal: sig,
                            lsb: 0,
                        },
                        width: total_width(&ty),
                        signed: ty.signed,
                        span,
                    }),
                    _ => None,
                },
                _ => None,
            };
            let width = p.ty.as_ref().map_or(0, total_width);
            list.push((
                Connection {
                    port: p.name.clone(),
                    expr,
                    span,
                },
                width,
            ));
        }
        let n = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        for (k, &id) in ids.iter().enumerate() {
            let k = u32::try_from(k).unwrap_or(u32::MAX);
            self.instances[id].connections = list
                .iter()
                .map(|(c, w)| match &c.expr {
                    // LRM 23.3.3.5: an expression as wide as all instances
                    // together is split, the leftmost instance taking the
                    // leftmost bits.
                    Some(e) if n > 1 && *w > 0 && Some(e.width) == w.checked_mul(n) => Connection {
                        expr: Some(slice_expr(e, (n - 1 - k) * w, *w)),
                        ..c.clone()
                    },
                    _ => c.clone(),
                })
                .collect();
        }
    }

    /// Records the connections of a black-box instance by port name, or by
    /// position for unnamed connections.
    pub(crate) fn lower_blackbox_connections(
        &mut self,
        env: &Env,
        hier: &SyntaxNode,
        ids: &[InstanceId],
    ) {
        let Some(cur) = self.current() else { return };
        self.cur_unit = self.lib.unit_of(hier);
        let dflt = self.span_or_own(hier, cur);
        let Some(list) = ast::child(hier, SyntaxKind::ArgList) else {
            return;
        };
        let mut out = Vec::new();
        for (i, a) in list.children().enumerate() {
            let span = self.span_or(&a, dflt);
            let port = match a.kind() {
                SyntaxKind::NamedArg => ast::name_of(&a).unwrap_or_default(),
                _ => i.to_string(),
            };
            let expr = ast::exprs(&a)
                .first()
                .map(|x| self.lower_expr(env, x, span));
            out.push(Connection { port, expr, span });
        }
        for &id in ids {
            self.instances[id].connections = out.clone();
        }
    }
}
