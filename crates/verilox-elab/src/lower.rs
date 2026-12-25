// SPDX-License-Identifier: Apache-2.0
use std::rc::Rc;

use verilox_const::{Bit, LogicVec};
use verilox_diag::Code;
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::check::Res;
use crate::elab::{Conn, Elab};
use crate::eval::{
    is_aggregate, is_assign_op, is_prefix, same_type, select_elem, string_bits, CastTo, Shape,
};
use crate::inline::{body_items, Actual, Callee, Inlining};
use crate::ir::{
    BinaryOp, CaseKind, Connection, Edge, Event, Expr, ExprKind, Function, FunctionArg, Process,
    ProcessKind, Qualifier, SignalId, Stmt, UnaryOp,
};
use crate::range::Range;
use crate::scope::{Env, Frame, FrameId, ItemUse, Sym};
use crate::ty::{dim_size, Base, Ty, Value};
use crate::unroll::{effects, guarded, join, set_flag, Jumps};
use crate::InstanceId;

/// Width of a type including its unpacked dimensions.
pub(crate) fn total_width(t: &Ty) -> u32 {
    t.unpacked_sizes()
        .iter()
        .fold(t.width(), |w, &n| w.saturating_mul(n))
}

/// Bits `lsb..lsb + width` of an expression. Bitwise operations are sliced
/// through, and so are the low bits of `+`, `-`, `*` and `<<`, which depend
/// only on the low bits of their operands.
pub(crate) fn slice_expr(e: &Expr, lsb: u32, width: u32) -> Expr {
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
pub(crate) fn resize_expr(e: Expr, width: u32) -> Expr {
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
pub(crate) fn yields_pattern(e: &SyntaxNode) -> bool {
    match e.kind() {
        SyntaxKind::AssignPatternExpr | SyntaxKind::TaggedExpr => true,
        SyntaxKind::ParenExpr => ast::exprs(e).first().is_some_and(yields_pattern),
        SyntaxKind::ConditionalExpr => ast::exprs(e).iter().skip(1).any(yields_pattern),
        _ => false,
    }
}

/// `n` copies of `e`.
/// A comparison or logical operator: its 1-bit value does not depend on the
/// width of the context (LRM 11.6.1).
fn one_bit_result(e: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    match e.kind() {
        BinaryExpr => matches!(
            ast::operator(e),
            Some(
                EqEq | BangEq
                    | EqEqEq
                    | BangEqEq
                    | EqEqQuestion
                    | BangEqQuestion
                    | Lt
                    | Le
                    | Gt
                    | Ge
                    | AmpAmp
                    | PipePipe
                    | Arrow
                    | DoubleArrow
            )
        ),
        UnaryExpr => matches!(ast::operator(e), Some(Bang)),
        _ => false,
    }
}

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
pub(crate) fn unset(ty: &Ty, span: Span) -> Expr {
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
pub(crate) fn with_sign(e: Expr, signed: bool) -> Expr {
    if e.signed == signed {
        e
    } else {
        sign_call(e, signed)
    }
}

fn sign_call(e: Expr, signed: bool) -> Expr {
    let name = if signed { "$signed" } else { "$unsigned" };
    Expr {
        width: e.width,
        signed,
        span: e.span,
        kind: ExprKind::Call(name.into(), vec![e]),
    }
}

/// `e` as one operand: the width and sign of its context stop at it instead
/// of reaching its own operands (LRM 11.6.1).
pub(crate) fn isolate(e: Expr) -> Expr {
    let signed = e.signed;
    if is_open(&e) {
        sign_call(e, signed)
    } else {
        e
    }
}

/// `cur` after the increment or decrement `e`.
fn stepped(cur: Expr, e: &SyntaxNode, span: Span) -> Expr {
    let op = if ast::has_token(e, SyntaxKind::PlusPlus) {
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
    Expr {
        width: cur.width,
        signed: cur.signed,
        span,
        kind: ExprKind::Binary(op, Box::new(cur), Box::new(one)),
    }
}

/// Whether the context of `e` reaches its operands.
fn is_open(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Binary(op, ..) => keeps_right(*op) || takes_context(*op),
        ExprKind::Unary(op, _) => matches!(op, UnaryOp::Plus | UnaryOp::Neg | UnaryOp::Not),
        ExprKind::Cond(..) => true,
        _ => false,
    }
}

/// Whether both operands of a binary operation take the width of the context.
fn takes_context(op: BinaryOp) -> bool {
    use BinaryOp as B;
    matches!(
        op,
        B::Add | B::Sub | B::Mul | B::Div | B::Mod | B::And | B::Or | B::Xor | B::Xnor
    )
}

/// Whether only the left operand takes the width of the context.
fn keeps_right(op: BinaryOp) -> bool {
    use BinaryOp as B;
    matches!(op, B::Shl | B::Shr | B::AShl | B::AShr | B::Pow)
}

/// Undoes `isolate` where the context, `width` bits and `signed`, changes
/// nothing.
fn relax(e: Expr, width: u32, signed: bool) -> Expr {
    let sub = |x: Box<Expr>| Box::new(relax(*x, width, signed));
    let kind = match e.kind {
        ExprKind::Call(name, mut args) if name == "$signed" || name == "$unsigned" => {
            let same = |x: &Expr| is_open(x) && x.signed == e.signed && x.width == e.width;
            if e.signed == signed && e.width >= width && args.len() == 1 && same(&args[0]) {
                return relax(args.remove(0), width, signed);
            }
            ExprKind::Call(name, args)
        }
        ExprKind::Binary(op, a, b) if keeps_right(op) => ExprKind::Binary(op, sub(a), b),
        ExprKind::Binary(op, a, b) if takes_context(op) => ExprKind::Binary(op, sub(a), sub(b)),
        ExprKind::Unary(op @ (UnaryOp::Plus | UnaryOp::Neg | UnaryOp::Not), a) => {
            ExprKind::Unary(op, sub(a))
        }
        ExprKind::Cond(c, a, b) => ExprKind::Cond(c, sub(a), sub(b)),
        kind => kind,
    };
    Expr { kind, ..e }
}

/// `e` in a context of `width` bits without other operands.
fn closed(e: Expr, width: u32) -> Expr {
    let e = settle(e, width);
    let (width, signed) = (width.max(e.width), e.signed);
    relax(e, width, signed)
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
    /// `inner` with `above` and `below` more bits outside the signal.
    Partly {
        inner: Box<Target>,
        above: u32,
        below: u32,
    },
}

impl Target {
    /// What a reference with the shape `s` reads.
    fn into_expr(self, s: Shape, span: Span) -> Expr {
        match self {
            Target::Bits {
                home: Home::Signal(signal),
                lsb,
                width,
                ..
            } => Expr {
                kind: ExprKind::Signal { signal, lsb },
                width,
                signed: s.signed,
                span,
            },
            Target::Bits {
                home: Home::Local(name),
                lsb,
                width,
                root,
                ..
            } => Expr {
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
            Target::Run { place, .. } => Expr {
                signed: s.signed,
                span,
                ..place
            },
            Target::Outside { ty } => Expr {
                signed: s.signed,
                ..no_bits(total_width(&ty).max(1), span)
            },
            Target::Partly { .. } => {
                let parts = self.pieces(s, span);
                Expr {
                    width: parts.iter().map(|p| p.width).fold(0, u32::saturating_add),
                    kind: ExprKind::Concat(parts),
                    signed: false,
                    span,
                }
            }
        }
    }

    /// The target with the bits outside the signal apart, most significant
    /// first.
    fn pieces(self, s: Shape, span: Span) -> Vec<Expr> {
        match self {
            Target::Partly {
                inner,
                above,
                below,
            } => {
                let outside = |n: u32| (n > 0).then(|| no_bits(n, span));
                let inner = inner.into_expr(s, span);
                outside(above)
                    .into_iter()
                    .chain([inner])
                    .chain(outside(below))
                    .collect()
            }
            target => vec![target.into_expr(s, span)],
        }
    }
}

/// Bits outside a signal: x when read, and a target nothing is written to.
fn no_bits(width: u32, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Const(LogicVec::xs(width)),
        width,
        signed: false,
        span,
    }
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
    /// Bits `lsb..lsb + width` below `above` bits and above `below` bits that
    /// the value does not have.
    Partly {
        lsb: u32,
        width: u32,
        above: u32,
        below: u32,
        ty: Ty,
    },
}

impl Picked {
    fn into_ty(self) -> Ty {
        match self {
            Picked::Fixed { ty, .. }
            | Picked::Run { ty, .. }
            | Picked::Outside { ty }
            | Picked::Partly { ty, .. } => ty,
        }
    }
}

/// The values of `index` that select `width` bits inside `size` bits from
/// `bias + stride * index`, and whether it can have others below or above.
fn index_bounds(index: &Expr, stride: i64, bias: i64, width: u32, size: u32) -> IndexBounds {
    let last = i64::from(size) - i64::from(width) - bias;
    let step = stride.saturating_abs().max(1);
    let (low, high) = if stride < 0 {
        (-last.div_euclid(step), bias.div_euclid(step))
    } else {
        (-bias.div_euclid(step), last.div_euclid(step))
    };
    let values = Range::of(index);
    IndexBounds {
        low,
        high,
        below: values.min < low,
        above: values.max > high,
    }
}

struct IndexBounds {
    low: i64,
    high: i64,
    below: bool,
    above: bool,
}

/// Whether a run-time index is in its bounds; `None` when it always is.
fn in_bounds(index: &Expr, b: &IndexBounds) -> Option<Expr> {
    let span = index.span;
    let bit = |op, x: Expr, y: Expr| Expr {
        kind: ExprKind::Binary(op, Box::new(x), Box::new(y)),
        width: 1,
        signed: false,
        span,
    };
    let side = |op, limit: i64| {
        let width = index.width.max(number_width(limit, index.signed));
        let limit = number(limit, width, index.signed, span);
        bit(op, index.clone(), limit)
    };
    let low = b.below.then(|| side(BinaryOp::Ge, b.low));
    let high = b.above.then(|| side(BinaryOp::Le, b.high));
    match (low, high) {
        (Some(low), Some(high)) => Some(bit(BinaryOp::LogAnd, low, high)),
        (low, high) => low.or(high),
    }
}

fn number_width(v: i64, signed: bool) -> u32 {
    64 - v.unsigned_abs().leading_zeros() + u32::from(signed)
}

fn number(v: i64, width: u32, signed: bool, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Const(LogicVec::from_i64(width, v, signed)),
        width,
        signed,
        span,
    }
}

/// `index` where `inside` holds, elsewhere one for which
/// `bias + stride * index` is past `total` bits: an index outside a
/// dimension must not reach another element of the array (LRM 7.4.6).
fn held_outside(index: Expr, inside: Option<Expr>, stride: i64, bias: i64, total: u32) -> Expr {
    let Some(inside) = inside else {
        return index;
    };
    let past = if stride < 0 {
        bias.div_euclid(stride.saturating_abs()) + 1
    } else {
        (i64::from(total) - bias).div_euclid(stride.max(1)) + 1
    }
    .max(0);
    let (signed, span) = (index.signed, index.span);
    let width = index.width.max(number_width(past, signed));
    let past = number(past, width, signed, span);
    Expr {
        kind: ExprKind::Cond(Box::new(inside), Box::new(index), Box::new(past)),
        width,
        signed,
        span,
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
    let wide = |e: Expr| with_sign(resize_expr(isolate(e), width), true);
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

/// Whether a statement has a loop that did not unroll.
fn has_loop(s: &Stmt) -> bool {
    match s {
        Stmt::Loop { .. } => true,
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

pub(crate) fn case_kind(s: &SyntaxNode) -> CaseKind {
    if ast::has_token(s, SyntaxKind::KwInside) {
        CaseKind::Inside
    } else if ast::has_token(s, SyntaxKind::KwCasez) {
        CaseKind::Casez
    } else if ast::has_token(s, SyntaxKind::KwCasex) {
        CaseKind::Casex
    } else {
        CaseKind::Case
    }
}

/// The value of a `supply0` or `supply1` net declarator.
pub fn supply(declarator: &SyntaxNode) -> Option<bool> {
    let decl = declarator
        .parent()
        .filter(|d| d.kind() == SyntaxKind::NetDecl)?;
    let has = |k| ast::has_token(&decl, k);
    match (has(SyntaxKind::KwSupply0), has(SyntaxKind::KwSupply1)) {
        (true, _) => Some(false),
        (_, true) => Some(true),
        _ => None,
    }
}

/// The value that a `tri0` or `tri1` net declarator is pulled to
/// (LRM 6.6.5).
pub fn pull(declarator: &SyntaxNode) -> Option<bool> {
    let decl = declarator
        .parent()
        .filter(|d| d.kind() == SyntaxKind::NetDecl)?;
    let has = |k| ast::has_token(&decl, k);
    match (has(SyntaxKind::KwTri0), has(SyntaxKind::KwTri1)) {
        (true, _) => Some(false),
        (_, true) => Some(true),
        _ => None,
    }
}

/// The unbounded `$` side of a value range.
pub(crate) fn is_dollar(e: &SyntaxNode) -> bool {
    e.kind() == SyntaxKind::LiteralExpr
        && ast::first_token(e).is_some_and(|t| t.kind() == SyntaxKind::Dollar)
}

pub(crate) fn qualifier(node: &SyntaxNode) -> Qualifier {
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

    pub(crate) fn span_or(&self, n: &SyntaxNode, dflt: Span) -> Span {
        self.span_of(n).unwrap_or(dflt)
    }

    fn span_or_own(&mut self, n: &SyntaxNode, cur: InstanceId) -> Span {
        self.span_of(n).unwrap_or_else(|| self.own_span(cur))
    }

    pub(crate) fn opaque(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Expr {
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

    /// Lowers a value assigned to `width` bits, or with width 0 a
    /// self-determined expression.
    pub(crate) fn lower_sized(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        dflt: Span,
        width: u32,
    ) -> Expr {
        closed(self.lower_operand(env, e, dflt), width)
    }

    /// Lowers an expression whose context is not known yet: `'0`, `'1`,
    /// `'x` and `'z` are left for `settle`.
    fn lower_operand(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Expr {
        use SyntaxKind::*;
        if let Some(u) = crate::scope::item_use(env, e) {
            let span = self.span_or(e, dflt);
            let konst = |v: LogicVec| Expr {
                width: v.width(),
                signed: v.is_signed(),
                kind: ExprKind::Const(v),
                span,
            };
            return match u {
                ItemUse::Elem(a) => match (a.expr, a.value) {
                    (Some(x), _) => Expr { span, ..x },
                    (None, Some(v)) => konst(v),
                    (None, None) => konst(LogicVec::xs(a.ty.width().max(1))),
                },
                ItemUse::Index(k) => konst(LogicVec::from_i64(32, k, true)),
            };
        }
        if let Some((x, at, ty)) = self.let_expansion(env, e) {
            let span = self.span_or(e, dflt);
            return match ty {
                // A typed formal casts its actual (LRM 11.12).
                Some(t) => {
                    let w = t.width().max(1);
                    let v = self.lower_sized(&at, &x, span, w);
                    isolate(with_sign(resize_expr(v, w), t.signed))
                }
                None => self.lower_operand(&at, &x, span),
            };
        }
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
        ) && !(e.kind() == ReplicationExpr && self.shape(env, e).width == 0)
            || one_bit_result(e);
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
        if matches!(e.kind(), CallExpr | MemberExpr) {
            if let Some(m) = self.method_call(env, e) {
                if let Some(v) = self.lower_method(env, &m, span, dflt) {
                    return v;
                }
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
            StreamingExpr => match self.lower_stream(env, e, dflt) {
                Some(v) => v,
                None => self.opaque(env, e, dflt),
            },
            IncDecExpr if is_prefix(e) => match sub.first() {
                Some(x) => {
                    let x = self.lower_expr(env, x, dflt);
                    isolate(stepped(x, e, span))
                }
                None => mk(ExprKind::Opaque(Vec::new()), 1, false),
            },
            // LRM 11.3.6: the value assigned, of the target's type. The
            // assignment runs before the statement, so this reads it.
            AssignExpr => match sub.first() {
                Some(target) => self.lower_operand(env, target, dflt),
                None => self.opaque(env, e, dflt),
            },
            ParenExpr | IncDecExpr => match sub.first() {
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
                        _ => (closed(a, 0), 1, false),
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
                    use BinaryOp as B;
                    let a = self.lower_operand(env, a, dflt);
                    let optional = matches!(op, B::LogAnd | B::LogOr | B::Implies);
                    self.inlining.optional += u32::from(optional);
                    let b = self.lower_operand(env, b, dflt);
                    self.inlining.optional -= u32::from(optional);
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
                        | B::Ge => {
                            let sg = a.signed && b.signed;
                            let side = |x| relax(settle(x, wider), wider, sg);
                            (side(a), side(b), 1, false)
                        }
                        B::LogAnd | B::LogOr | B::Implies | B::Iff => {
                            (closed(a, 0), closed(b, 0), 1, false)
                        }
                        B::Shl | B::Shr | B::AShl | B::AShr | B::Pow => {
                            let (w, sg) = (a.width, a.signed);
                            (a, closed(b, 0), w, sg)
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
            ConditionalExpr if sub.first().is_some_and(crate::pattern::has_matches) => {
                match self.lower_cond_matches(env, e, dflt) {
                    Some(x) => x,
                    None => self.opaque(env, e, dflt),
                }
            }
            ConditionalExpr => match (sub.first(), sub.get(1), sub.get(2)) {
                (Some(c), Some(a), Some(b)) => {
                    let c = self.lower_expr(env, c, dflt);
                    self.inlining.optional += 1;
                    let a = self.lower_operand(env, a, dflt);
                    let b = self.lower_operand(env, b, dflt);
                    self.inlining.optional -= 1;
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
                let written = match e.children().next() {
                    Some(n) if n.kind() == NameExpr => ast::path_segments(&n).join("::"),
                    Some(n) => ast::text(&n),
                    None => String::new(),
                };
                let callee = self
                    .callee(env, e)
                    .filter(|_| self.call_target(env, e).is_some());
                let (name, args) = match callee {
                    Some(c) if self.has_effects(&c) => {
                        return self.lower_call_with_effects(env, e, &c, span);
                    }
                    Some(c) => {
                        let name = self.record_function(env, e, &c, &written);
                        let args = self.function_args(env, e, &c, dflt);
                        (name.unwrap_or(written), args)
                    }
                    None => (written, self.call_args(env, e, dflt)),
                };
                let s = self.shape(env, e);
                mk(ExprKind::Call(name, args), s.width, s.signed)
            }
            SystemCallExpr => {
                let name = ast::first_token(e)
                    .map(|t| t.text().to_string())
                    .unwrap_or_default();
                let args = self.call_args(env, e, dflt);
                let s = self.shape(env, e);
                mk(ExprKind::Call(name, args), s.width, s.signed)
            }
            CastExpr => self
                .lower_cast(env, e, &sub, dflt)
                .unwrap_or_else(|| self.opaque(env, e, dflt)),
            InsideExpr => {
                let common = self.common_shape(env, &sub);
                self.lower_inside(env, &sub, common, span, dflt)
                    .unwrap_or_else(|| self.opaque(env, e, dflt))
            }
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
                Some(isolate(with_sign(x, signed)))
            }
            CastTo::Width(w) => {
                let x = self.lower_sized(env, operand, dflt, w);
                Some(isolate(resize_expr(x, w)))
            }
            CastTo::Ty(t) if t.is_integral() && t.unpacked.is_empty() => {
                let x = self.lower_sized(env, operand, dflt, t.width());
                let x = with_sign(resize_expr(x, t.width().max(1)), t.signed);
                Some(isolate(x))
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
        common: Shape,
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
        let a = settle(self.lower_operand(env, a, dflt), common.width);
        // Every comparison happens at the common width and signedness.
        let (a_width, a_signed) = (a.width, a.signed);
        let item_value = |v: Expr| {
            let v = settle(v, common.width);
            let v = match a_width.max(v.width) < common.width {
                true => widen(v, common.width, common.signed),
                false => v,
            };
            match a_signed && v.signed && !common.signed {
                true => with_sign(v, false),
                false => v,
            }
        };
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
                        let b = item_value(self.lower_operand(env, bound, dflt));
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
                let v = item_value(self.lower_operand(env, item, dflt));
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

    /// The arguments of a function call in the order of the declaration.
    fn function_args(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        callee: &Callee,
        dflt: Span,
    ) -> Vec<Expr> {
        let def_env = Env {
            frames: callee.frames.clone(),
            ..Env::default()
        };
        let formals = self.formals(&def_env, &callee.node);
        let mut out = Vec::new();
        for (f, actual) in formals.iter().zip(self.actuals(&formals, e)) {
            let width = total_width(&f.ty).max(1);
            let (env, x) = match &actual {
                Some(Actual::Given(x)) => (env, x),
                Some(Actual::Default(x)) => (&def_env, x),
                None => {
                    out.push(no_bits(width, self.span_or(e, dflt)));
                    continue;
                }
            };
            out.push(if yields_pattern(x) {
                self.lower_to(env, x, &f.ty, dflt)
            } else {
                self.lower_sized(env, x, dflt, width)
            });
        }
        out
    }

    /// The arguments of a system function call.
    fn call_args(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Vec<Expr> {
        let Some(list) = ast::child(e, SyntaxKind::ArgList) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for a in list.children() {
            for x in ast::exprs(&a) {
                if matches!(self.lookup_expr(env, &x), Some(Sym::Type(_))) {
                    continue;
                }
                out.push(self.lower_expr(env, &x, dflt));
            }
        }
        out
    }

    fn lower_ref(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Expr {
        let s = self.shape(env, e);
        let span = self.span_or(e, dflt);
        match self.target(env, e, dflt) {
            Some(target) => target.into_expr(s, span),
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
        if let Some(ItemUse::Elem(a)) = crate::scope::item_use(env, e) {
            if let Some(place) = a.expr {
                return Some(Target::Run { place, ty: a.ty });
            }
        }
        match e.kind() {
            NameExpr => match self.resolve(env, e) {
                Some(Res::Signal { ty, id, .. }) => {
                    let home = match id {
                        Some(sig) => Home::Signal(sig),
                        None => Home::Local(env.local_name(&ast::path_segments(e).pop()?)),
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
                            width: total_width(&m.ty),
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
                            place: slice_expr(&place, m.offset, total_width(&m.ty)),
                            ty: m.ty.clone(),
                        })
                    }
                    Some(Target::Outside { ty }) => {
                        let m = ty.members.iter().find(|m| m.name == name)?;
                        Some(Target::Outside { ty: m.ty.clone() })
                    }
                    Some(Target::Partly { .. }) => None,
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
                    Target::Partly { .. } => return None,
                };
                let unpacked = !ty.unpacked.is_empty();
                let element = total_width(&select_elem(ty));
                let mut edge = None;
                let picked = match self.pick(env, e, &sub, ty)? {
                    Picked::Partly {
                        lsb,
                        width,
                        above,
                        below,
                        ty,
                    } => {
                        edge = Some((above, below));
                        Picked::Fixed { lsb, width, ty }
                    }
                    picked => picked,
                };
                let mk = |kind, width| Expr {
                    kind,
                    width,
                    signed: false,
                    span,
                };
                let found = match (base, picked) {
                    (Target::Partly { .. }, _) | (_, Picked::Partly { .. }) => return None,
                    (Target::Outside { .. }, p) => {
                        return Some(Target::Outside { ty: p.into_ty() })
                    }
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
                        let index = self.lower_expr(env, &index, dflt);
                        let whole = lsb == 0 && from == root;
                        let bounds = index_bounds(&index, stride, bias, width, from);
                        let inside = in_bounds(&index, &bounds).filter(|_| !whole);
                        let kind = match home {
                            Home::Signal(signal) if inside.is_some() && !unpacked => {
                                ExprKind::Select {
                                    base: Box::new(mk(ExprKind::Signal { signal, lsb }, from)),
                                    index: Box::new(index),
                                    stride,
                                    bias,
                                }
                            }
                            Home::Signal(signal) => {
                                if inside.is_some() && width != element {
                                    return None;
                                }
                                let bias = bias + i64::from(lsb);
                                let index = held_outside(index, inside, stride, bias, root);
                                ExprKind::Dynamic {
                                    signal,
                                    index: Box::new(index),
                                    stride,
                                    bias,
                                }
                            }
                            Home::Local(name) => ExprKind::Select {
                                base: Box::new(if lsb == 0 && from == root {
                                    mk(ExprKind::Local(name), from)
                                } else {
                                    mk(ExprKind::LocalBits { name, lsb }, from)
                                }),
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
                        let bounds = index_bounds(&index, stride, bias, width, place.width);
                        let inside = in_bounds(&index, &bounds);
                        let kind = match place.kind {
                            ExprKind::Dynamic {
                                signal,
                                index: outer,
                                stride: outer_stride,
                                bias: outer_bias,
                            } if unpacked && outer_stride % stride == 0 => {
                                if inside.is_some() && width != element {
                                    return None;
                                }
                                let bias = outer_bias + bias;
                                let ratio = outer_stride / stride;
                                let total = self.signal_width(signal);
                                let index = joined_index(*outer, index, ratio, size);
                                ExprKind::Dynamic {
                                    signal,
                                    index: Box::new(held_outside(
                                        index, inside, stride, bias, total,
                                    )),
                                    stride,
                                    bias,
                                }
                            }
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
                };
                Some(match edge {
                    Some((above, below)) => Target::Partly {
                        inner: Box::new(found),
                        above,
                        below,
                    },
                    None => found,
                })
            }
            CallExpr | ConcatExpr | ReplicationExpr => {
                let ty = self.expr_ty(env, e)?;
                let place = self.lower_expr(env, e, dflt);
                (place.width == total_width(&ty)).then_some(Target::Run { place, ty })
            }
            _ => None,
        }
    }

    fn signal_width(&self, signal: SignalId) -> u32 {
        let signals = &self.instances[signal.instance()].signals;
        signals
            .get(signal.index())
            .map_or(u32::MAX, |s| total_width(&s.ty))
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
        // Only a constant expression: a call can return a value for an
        // unknown argument, through a `default` branch.
        let mut known = |x: Option<&SyntaxNode>| {
            x.filter(|x| self.is_const(env, x))
                .and_then(|x| self.eval_self(env, x).as_i64())
        };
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
        let bits = |n: i64| u32::try_from(n).ok().map(|n| n.saturating_mul(ew));
        let (from, to) = (lo.max(0), (lo + count).min(n));
        let (lsb, width, ty) = (bits(from)?, bits(to - from)?, of(count));
        if to - from == count {
            return Some(Picked::Fixed { lsb, width, ty });
        }
        Some(Picked::Partly {
            lsb,
            width,
            above: bits(lo + count - to)?,
            below: bits(from - lo)?,
            ty,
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
            && l.kind() != SyntaxKind::StreamingExpr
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
        if r.kind() == SyntaxKind::StreamingExpr && l.kind() != SyntaxKind::StreamingExpr {
            if let Some(v) = self.lower_stream(env, r, dflt) {
                // LRM 11.4.14.1: a wider target takes the stream from its
                // left and zeros on the right.
                return match width.checked_sub(v.width) {
                    Some(0) | None => {
                        slice_expr(&v, v.width.saturating_sub(width), width.min(v.width))
                    }
                    Some(pad) => Expr {
                        span: v.span,
                        width,
                        signed: false,
                        kind: ExprKind::Concat(vec![
                            v,
                            Expr {
                                kind: ExprKind::Const(LogicVec::zeros(pad)),
                                width: pad,
                                signed: false,
                                span: self.span_or(r, dflt),
                            },
                        ]),
                    },
                };
            }
        }
        let value = self.lower_sized(env, r, dflt, width);
        if l.kind() == SyntaxKind::StreamingExpr && value.width > width && width > 0 {
            // LRM 11.4.14.3: the stream takes the leftmost bits.
            return slice_expr(&value, value.width - width, width);
        }
        value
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
                let one = self.lower_default(env, d, &elem, dflt);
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
                    parts.push(match (slot, &items.default) {
                        (Some(x), _) => self.lower_to(env, &x, &elem, dflt),
                        (None, Some(d)) => self.lower_default(env, d, &elem, dflt),
                        (None, None) => unset(&elem, span),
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
                    .or_else(|| items.positional.get(k).cloned());
                parts.push(match (src, &items.default) {
                    (Some(x), _) => self.lower_to(env, &x, &m.ty, dflt),
                    (None, Some(d)) => self.lower_default(env, d, &m.ty, dflt),
                    (None, None) => unset(&m.ty, span),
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
                let one = self.lower_default(env, d, &elem, dflt);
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
                        .or_else(|| items.positional.get(k as usize).cloned());
                    parts.push(match (src, &items.default) {
                        (Some(x), _) => self.lower_to(env, &x, &elem, dflt),
                        (None, Some(d)) => self.lower_default(env, d, &elem, dflt),
                        (None, None) => unset(&elem, span),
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
    /// A `default:` item of a pattern as a value of `ty`; see `eval_default`.
    fn lower_default(&mut self, env: &Env, d: &SyntaxNode, ty: &Ty, dflt: Span) -> Expr {
        if self.is_const(env, d) {
            let width = total_width(ty);
            if let Some(v) = flatten(&self.eval_default(env, d, ty)).filter(|v| v.width() == width)
            {
                return Expr {
                    width,
                    signed: ty.signed && ty.unpacked.is_empty(),
                    span: self.span_or(d, dflt),
                    kind: ExprKind::Const(v),
                };
            }
        }
        if !is_aggregate(ty) || self.expr_ty(env, d).is_some_and(|t| same_type(&t, ty)) {
            return self.lower_to(env, d, ty, dflt);
        }
        let span = self.span_or(d, dflt);
        let elem = select_elem(ty);
        if let Some(&dim) = ty.unpacked.first().or(ty.packed.first()) {
            let one = self.lower_default(env, d, &elem, dflt);
            return replicate(one, dim_size(dim), span);
        }
        let mut members: Vec<_> = ty.members.iter().collect();
        members.sort_by_key(|m| std::cmp::Reverse(m.offset));
        let parts: Vec<Expr> = members
            .into_iter()
            .map(|m| self.lower_default(env, d, &m.ty, dflt))
            .collect();
        Expr {
            width: parts.iter().map(|p| p.width).fold(0, u32::saturating_add),
            signed: false,
            span,
            kind: ExprKind::Concat(parts),
        }
    }

    pub(crate) fn lower_to(&mut self, env: &Env, x: &SyntaxNode, ty: &Ty, dflt: Span) -> Expr {
        let width = total_width(ty).max(1);
        match x.kind() {
            SyntaxKind::TaggedExpr => return self.lower_tagged(env, x, ty, dflt),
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

    pub(crate) fn lower_lhs(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Vec<Expr> {
        match e.kind() {
            SyntaxKind::ConcatExpr | SyntaxKind::ParenExpr => ast::exprs(e)
                .iter()
                .flat_map(|x| self.lower_lhs(env, x, dflt))
                .collect(),
            SyntaxKind::StreamingExpr => match self.stream_target(env, e, dflt) {
                Some(parts) => parts,
                None => vec![self.lower_expr(env, e, dflt)],
            },
            SyntaxKind::SelectExpr => {
                let (s, span) = (self.shape(env, e), self.span_or(e, dflt));
                match self.target(env, e, dflt) {
                    Some(target) => target.pieces(s, span),
                    None => vec![self.lower_expr(env, e, dflt)],
                }
            }
            _ => vec![self.lower_expr(env, e, dflt)],
        }
    }

    /// The targets of a streaming concatenation (LRM 11.4.14.3): with `<<`,
    /// its slices from the rightmost one on take the bits of the value from
    /// the left.
    fn stream_target(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Option<Vec<Expr>> {
        let braces = e
            .children_with_tokens()
            .filter(|t| t.kind() == SyntaxKind::LBrace);
        let start = braces.last()?.text_range().start();
        let (items, size): (Vec<_>, Vec<_>) =
            e.children().partition(|c| c.text_range().start() > start);
        let mut parts = Vec::new();
        for x in &items {
            if !self.expr_ty(env, x).is_none_or(|t| t.is_integral()) {
                return None;
            }
            parts.extend(self.lower_lhs(env, x, dflt));
        }
        if ast::has_token(e, SyntaxKind::Shr) {
            return Some(parts);
        }
        let size = match size.first() {
            None => 1,
            Some(s) => match self.lookup_expr(env, s) {
                Some(Sym::Type(t)) => t.width(),
                _ if s.kind() == SyntaxKind::DataType => self.resolve_type(env, s).width(),
                _ => u32::try_from(self.eval_self(env, s).as_i64()?).ok()?,
            },
        };
        let total = parts.iter().map(|p| p.width).fold(0, u32::saturating_add);
        if size == 0 || total > verilox_const::MAX_WIDTH {
            return None;
        }
        let all = Expr {
            kind: ExprKind::Concat(parts),
            width: total,
            signed: false,
            span: self.span_or(e, dflt),
        };
        let mut out = Vec::new();
        for lsb in (0..total).step_by(size as usize) {
            let slice = slice_expr(&all, lsb, size.min(total - lsb));
            match slice.kind {
                ExprKind::Concat(parts) => out.extend(parts),
                kind => out.push(Expr { kind, ..slice }),
            }
        }
        Some(out)
    }

    /// LRM 11.4.14: the value of a streaming concatenation, its operands
    /// packed left to right; `<<` takes slices from the right end first,
    /// each slice keeping its bit order. `None` when an operand is not
    /// integral or the slice size is not a constant.
    fn lower_stream(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Option<Expr> {
        let braces = e
            .children_with_tokens()
            .filter(|t| t.kind() == SyntaxKind::LBrace);
        let start = braces.last()?.text_range().start();
        let (items, size): (Vec<_>, Vec<_>) =
            e.children().partition(|c| c.text_range().start() > start);
        let mut parts = Vec::new();
        for x in &items {
            if !ast::is_expr(x.kind()) || !self.expr_ty(env, x).is_none_or(|t| t.is_integral()) {
                return None;
            }
            parts.push(self.lower_expr(env, x, dflt));
        }
        let total = parts.iter().map(|p| p.width).fold(0, u32::saturating_add);
        if total == 0 || total > verilox_const::MAX_WIDTH {
            return None;
        }
        let span = self.span_or(e, dflt);
        let all = Expr {
            kind: ExprKind::Concat(parts),
            width: total,
            signed: false,
            span,
        };
        if ast::has_token(e, SyntaxKind::Shr) {
            return Some(all);
        }
        let size = match size.first() {
            None => 1,
            Some(s) => match self.lookup_expr(env, s) {
                Some(Sym::Type(t)) => t.width(),
                _ if s.kind() == SyntaxKind::DataType => self.resolve_type(env, s).width(),
                _ if self.is_const(env, s) => {
                    u32::try_from(self.eval_self(env, s).as_i64()?).ok()?
                }
                _ => return None,
            },
        };
        if size == 0 {
            return None;
        }
        let slices = (0..total)
            .step_by(size as usize)
            .map(|lsb| slice_expr(&all, lsb, size.min(total - lsb)))
            .collect();
        Some(Expr {
            kind: ExprKind::Concat(slices),
            width: total,
            signed: false,
            span,
        })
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
            Declarator | AnsiPort => {
                let Some(name) = ast::name_of(node) else {
                    return Vec::new();
                };
                let Some(Sym::Signal {
                    ty, id: Some(sig), ..
                }) = self.lookup(env, &name)
                else {
                    return Vec::new();
                };
                // A variable gets its value once, before the first event
                // (LRM 6.8).
                let kind = match node.parent().map(|p| p.kind()) {
                    Some(NetDecl) => ProcessKind::Continuous,
                    _ => ProcessKind::Initial,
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
                let level = supply(node).or_else(|| pull(node));
                if pull(node).is_some() && ast::exprs(node).is_empty() {
                    self.pulls.push((cur, dflt));
                }
                let rhs = match (ast::exprs(node).last(), level) {
                    (Some(r), _) if yields_pattern(r) || kind == ProcessKind::Initial => {
                        self.lower_to(env, r, &ty, dflt)
                    }
                    (Some(r), _) => self.lower_sized(env, r, dflt, total_width(&ty)),
                    (None, Some(level)) => {
                        let width = total_width(&ty).max(1);
                        let bit = if level { Bit::One } else { Bit::Zero };
                        Expr {
                            kind: ExprKind::Const(LogicVec::fill(width, bit)),
                            width,
                            signed: false,
                            span: dflt,
                        }
                    }
                    (None, None) => return Vec::new(),
                };
                let assign = continuous(
                    Stmt::Assign {
                        lhs,
                        rhs,
                        blocking: true,
                        span: dflt,
                    },
                    dflt,
                );
                vec![Process { kind, ..assign }]
            }
            GateInstantiation => self.lower_gates(env, node, dflt, &scope),
            HierInstance => self.lower_primitive(env, node, dflt, &scope),
            NetAlias => {
                self.diag(
                    Code::Unfollowed,
                    Some(dflt),
                    "'alias' connects both ways, only the way to the net on the left is followed",
                );
                let nets = ast::exprs(node);
                nets.iter()
                    .zip(nets.iter().skip(1))
                    .map(|(l, r)| {
                        let span = self.span_or(l, dflt);
                        let lhs = self.lower_lhs(env, l, span);
                        let from = self.lower_expr(env, r, span);
                        let rhs = Expr {
                            width: from.width,
                            signed: false,
                            span,
                            kind: ExprKind::Opaque(vec![from]),
                        };
                        continuous(
                            Stmt::Assign {
                                lhs,
                                rhs,
                                blocking: true,
                                span,
                            },
                            span,
                        )
                    })
                    .collect()
            }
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
                let mut enable = None;
                let mut timing = stmt.clone();
                while timing.kind() == SeqBlock {
                    match timing
                        .children()
                        .find(|c| !matches!(c.kind(), Name | Attribute))
                    {
                        Some(first) => timing = first,
                        None => break,
                    }
                }
                if let Some(ec) = ast::child(&timing, EventControl) {
                    events = self.lower_events(env, &ec, dflt);
                    enable = self.event_enable(env, &ec, dflt);
                    if timing == stmt {
                        if let Some(inner) = stmt
                            .children()
                            .find(|c| !matches!(c.kind(), EventControl | DelayControl))
                        {
                            stmt = inner;
                        }
                    }
                }
                self.timing =
                    (!matches!(kind, ProcessKind::Initial | ProcessKind::Final)).then_some(timing);
                let mut e = env.clone();
                self.jumps = Jumps::default();
                self.inlining = Inlining::default();
                let mut body = self.lower_stmt(&mut e, &stmt, dflt);
                self.timing = None;
                if let Some(cond) = enable {
                    body = Stmt::If {
                        cond,
                        then_branch: Box::new(body),
                        else_branch: None,
                        qualifier: Qualifier::None,
                    };
                }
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

    /// LRM 9.4.2.3: what the `iff` clauses of an event control let through.
    /// Which of several events happened is not known in the body.
    fn event_enable(&mut self, env: &Env, ec: &SyntaxNode, dflt: Span) -> Option<Expr> {
        let events: Vec<SyntaxNode> = ast::children(ec, SyntaxKind::EventExpr).collect();
        let mut conds: Vec<Expr> = Vec::new();
        for ev in &events {
            if let Some(c) = ast::exprs(ev).get(1) {
                conds.push(self.lower_expr(env, c, dflt));
            }
        }
        let first = conds.first()?;
        if events.len() == 1 {
            return Some(first.clone());
        }
        let span = first.span;
        self.diag(
            Code::Unfollowed,
            Some(span),
            "'iff' in a list of events is not followed, when the block runs is unknown",
        );
        Some(Expr {
            kind: ExprKind::Opaque(conds),
            width: 1,
            signed: false,
            span,
        })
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
        let driver = |target: Expr, rhs: Expr, span: Span| Process {
            kind: ProcessKind::Continuous,
            events: Vec::new(),
            body: Stmt::Assign {
                lhs: vec![target],
                rhs,
                blocking: true,
                span,
            },
            scope: scope.to_string(),
            span,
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
            if matches!(kw, KwPullup | KwPulldown) {
                let level = Bit::from(kw == KwPullup);
                for o in outs {
                    self.pulls.extend(self.current().map(|id| (id, span)));
                    let value = Expr {
                        kind: ExprKind::Const(LogicVec::fill(o.width, level)),
                        width: o.width,
                        signed: false,
                        span,
                    };
                    out.push(driver(o, value, span));
                }
                continue;
            }
            if matches!(
                kw,
                KwTran | KwTranif0 | KwTranif1 | KwRtran | KwRtranif0 | KwRtranif1
            ) {
                let name = ast::first_token(node).map(|t| t.text().to_string());
                let message = format!(
                    "'{}' connects both ways, only the way to its first terminal is followed",
                    name.unwrap_or_default()
                );
                self.diag(Code::Unfollowed, Some(span), message);
            }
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
                None if matches!(kw, KwBufif0 | KwBufif1 | KwNotif0 | KwNotif1) => {
                    let Some(enable) = ins.get(1).cloned() else {
                        continue;
                    };
                    let bit = |kind| Expr {
                        kind,
                        width: 1,
                        signed: false,
                        span,
                    };
                    let on = match kw {
                        KwNotif0 | KwNotif1 => bit(ExprKind::Unary(UnaryOp::Not, Box::new(first))),
                        _ => first,
                    };
                    let off = bit(ExprKind::Const(LogicVec::fill(1, Bit::Z)));
                    let (a, b) = match kw {
                        KwBufif1 | KwNotif1 => (on, off),
                        _ => (off, on),
                    };
                    bit(ExprKind::Cond(Box::new(enable), Box::new(a), Box::new(b)))
                }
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
                out.push(driver(o, value.clone(), span));
            }
        }
        out
    }

    /// The items of a block or function body: declarations go into the
    /// innermost local frame, initializers and statements are lowered.
    pub(crate) fn block_items(
        &mut self,
        env: &mut Env,
        items: &[SyntaxNode],
        span: Span,
    ) -> Vec<Stmt> {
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
                        let outer = self.start_statement();
                        let rhs = self.lower_to(env, &init, &ty, span);
                        out.extend(self.end_statement(outer));
                        out.push(Stmt::Assign {
                            lhs: vec![Expr {
                                width: total_width(&ty).max(1),
                                signed: ty.signed,
                                span,
                                kind: ExprKind::Local(env.local_name(&n)),
                            }],
                            rhs,
                            blocking: true,
                            span,
                        });
                        out.extend(self.lower_effects(env, &init, true, span));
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
    fn record_function(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        callee: &Callee,
        name: &str,
    ) -> Option<String> {
        let cur = self.current()?;
        let Callee { node, frames } = callee.clone();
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
        let formals = self.formals(&def_env, &node);
        let actuals = self.actuals(&formals, e);
        let assigned = self.all_changed(&def_env, &node);
        let mut known = Vec::new();
        for (f, actual) in formals.into_iter().zip(&actuals) {
            let (env, x) = match actual {
                Some(Actual::Given(x)) => (env, x),
                Some(Actual::Default(x)) => (&def_env, x),
                None => continue,
            };
            if assigned.contains(&f.name) || self.try_const(env, x).is_none() {
                continue;
            }
            let value = self.eval_to(env, x, &f.ty);
            known.push((f.name, f.ty, value));
        }
        if known.is_empty() {
            return Some(general);
        }
        self.lowered_function(&node, frames, known, name, cur)
    }

    /// The name of a function lowered into instance `cur`, with the formals
    /// in `known` replaced by values: a loop whose bound is an argument
    /// unrolls only for a known one.
    pub(crate) fn lowered_function(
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
        let result = ast::name_of(f)?;
        let ret = self.function_return_ty(&frames, f);
        let def_env = Env {
            frames,
            ..Env::default()
        };
        let formals = self.formals(&def_env, f);
        let mut frame = Frame::default();
        for f in &formals {
            let (ty, id) = (f.ty.clone(), None);
            frame.names.insert(f.name.clone(), Sym::Signal { ty, id });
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
        let saved_calls = std::mem::take(&mut self.inlining);
        let span = self.span_or_own(f, cur);
        let body = Stmt::Block(self.block_items(&mut env, &body_items(f), span));
        self.cur_unit = saved_unit;
        self.fn_result = saved_ret;
        self.jumps = saved_jumps;
        self.inlining = saved_calls;
        Some(Function {
            name: key.to_string(),
            result,
            args: formals
                .iter()
                .map(|f| FunctionArg {
                    name: f.name.clone(),
                    width: total_width(&f.ty).max(1),
                    signed: f.ty.signed,
                    direction: f.dir,
                })
                .collect(),
            task: f.kind() == SyntaxKind::TaskDecl,
            width: total_width(&ret).max(1),
            signed: ret.signed,
            body,
            span,
        })
    }

    pub(crate) fn lower_stmt(&mut self, env: &mut Env, s: &SyntaxNode, dflt: Span) -> Stmt {
        let outer = self.start_statement();
        let stmt = self.lower_with_effects(env, s, dflt);
        let mut before = self.end_statement(outer);
        if before.is_empty() {
            return stmt;
        }
        before.push(stmt);
        Stmt::Block(before)
    }

    fn lower_with_effects(&mut self, env: &mut Env, s: &SyntaxNode, dflt: Span) -> Stmt {
        use SyntaxKind::*;
        let span = self.span_or(s, dflt);
        match s.kind() {
            AssignStmt | ExprStmt => {
                // An assignment in the statement runs first, so the
                // statement reads the value it leaves.
                let mut out: Vec<Stmt> = effects(s)
                    .into_iter()
                    .filter(|(x, always)| *always && x.kind() == AssignExpr)
                    .map(|(x, _)| self.lower_expr_stmt(env, &x, span))
                    .collect();
                let stmt = self.lower_statement(env, s, span);
                let after = self.statement_effects(env, s, true, false, span);
                if out.is_empty() {
                    return join(stmt, after);
                }
                out.push(join(stmt, after));
                Stmt::Block(out)
            }
            IfStmt | CaseStmt => {
                let mut out = Vec::new();
                for x in ast::exprs(s) {
                    out.extend(self.lower_effects(env, &x, false, span));
                }
                let stmt = self.lower_statement(env, s, span);
                if out.is_empty() {
                    return stmt;
                }
                out.push(stmt);
                Stmt::Block(out)
            }
            _ => self.lower_statement(env, s, span),
        }
    }

    /// LRM 6.23: a case on `type(...)` runs the first item whose type
    /// matches, which is known during elaboration.
    fn lower_type_case(
        &mut self,
        env: &mut Env,
        s: &SyntaxNode,
        selector: &SyntaxNode,
        span: Span,
    ) -> Stmt {
        let want = self.type_ref_ty(env, selector);
        let body = |item: &SyntaxNode| {
            item.children()
                .filter(|c| !ast::is_expr(c.kind()) && c.kind() != SyntaxKind::Attribute)
                .last()
        };
        let mut default = None;
        for item in ast::children(s, SyntaxKind::CaseItem) {
            if ast::has_token(&item, SyntaxKind::KwDefault) {
                default = default.or(Some(item));
                continue;
            }
            let hit = ast::exprs(&item).iter().any(|x| {
                x.kind() == SyntaxKind::TypeRefExpr
                    && crate::ty::types_match(&self.type_ref_ty(env, x), &want)
            });
            if hit {
                return body(&item).map_or(Stmt::Null, |b| self.lower_stmt(env, &b, span));
            }
        }
        default
            .and_then(|d| body(&d))
            .map_or(Stmt::Null, |b| self.lower_stmt(env, &b, span))
    }

    fn lower_statement(&mut self, env: &mut Env, s: &SyntaxNode, dflt: Span) -> Stmt {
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
                    if let Some(stop) = self.leave_jump() {
                        out.insert(0, set_flag(&stop, false, span));
                    }
                }
                env.locals.pop();
                Stmt::Block(out)
            }
            BreakStmt => self.lower_break(span),
            ContinueStmt => self.lower_continue(span),
            DisableStmt => {
                let block = ast::exprs(s).first().map(ast::path_segments);
                block
                    .and_then(|mut b| b.pop())
                    .and_then(|b| self.lower_disable(&b, span))
                    .unwrap_or_else(|| Stmt::Call("disable".into(), Vec::new()))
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
                if let Some(end) = self.lower_return(value.clone(), span) {
                    return end;
                }
                self.end_loops(0);
                Stmt::Return(value)
            }
            AssignStmt => self.lower_assign(env, s, span),
            ProcAssignStmt => self.lower_proc_assign(env, s, span),
            EventTriggerStmt => {
                let event = ast::exprs(s).into_iter().next();
                let Some(event) = event.filter(|_| self.timing.is_some()) else {
                    return Stmt::Null;
                };
                self.diag(
                    Code::Unfollowed,
                    Some(span),
                    "event trigger is not followed, when what waits for the event runs is unknown",
                );
                let lhs = self.lower_lhs(env, &event, span);
                let rhs = Expr {
                    width: lhs.iter().fold(0, |w, e| w.saturating_add(e.width)),
                    signed: false,
                    span,
                    kind: ExprKind::Opaque(Vec::new()),
                };
                Stmt::Assign {
                    lhs,
                    rhs,
                    blocking: true,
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
                if let Some(stmt) = self.lower_if_matches(env, s, &cond, span) {
                    return stmt;
                }
                if let Some(taken) = self.decided(env, &cond) {
                    let taken = branches.get(usize::from(!taken));
                    return taken.map_or(Stmt::Null, |b| self.lower_stmt(env, b, span));
                }
                let cond = self.lower_expr(env, &cond, span);
                self.jumps.branches += 1;
                let then = match branches.first() {
                    Some(b) => self.lower_stmt(env, b, span),
                    None => Stmt::Null,
                };
                let els = branches
                    .get(1)
                    .map(|b| Box::new(self.lower_stmt(env, b, span)));
                self.jumps.branches -= 1;
                Stmt::If {
                    cond,
                    then_branch: Box::new(then),
                    else_branch: els,
                    qualifier: qualifier(s),
                }
            }
            CaseStmt => {
                let kind = case_kind(s);
                let Some(selector) = ast::exprs(s).into_iter().next() else {
                    return Stmt::Null;
                };
                if selector.kind() == TypeRefExpr {
                    return self.lower_type_case(env, s, &selector, span);
                }
                if ast::has_token(s, KwMatches) {
                    return self.lower_case_matches(env, s, span);
                }
                let labels = ast::children(s, CaseItem).flat_map(|i| ast::exprs(&i));
                let operands: Vec<SyntaxNode> =
                    [selector.clone()].into_iter().chain(labels).collect();
                let common = self.common_shape(env, &operands);
                let sel = settle(self.lower_operand(env, &selector, span), common.width);
                // Conditions of the items when some label is a range.
                let mut ranges = Vec::new();
                let has_range = kind == CaseKind::Inside
                    && ast::children(s, CaseItem)
                        .flat_map(|i| ast::exprs(&i))
                        .any(|x| x.kind() == RangeExpr);
                let mut items = Vec::new();
                let mut default = None;
                self.jumps.branches += 1;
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
                            .lower_inside(env, &set, common, span, span)
                            .unwrap_or_else(|| self.opaque(env, &item, span));
                        ranges.push((cond, body));
                        continue;
                    }
                    let labels = ast::exprs(&item)
                        .iter()
                        .map(|x| settle(self.lower_operand(env, x, span), common.width))
                        .collect();
                    items.push(crate::ir::CaseItem { labels, body });
                }
                self.jumps.branches -= 1;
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
            ForStmt | ForeachStmt | WhileStmt | DoWhileStmt | RepeatStmt | ForeverStmt => {
                // Its condition is evaluated more than once.
                self.inlining.optional += 1;
                let s = self.lower_loop(env, s, span);
                self.inlining.optional -= 1;
                s
            }
            TimingStmt | LabeledStmt | WaitStmt => {
                let waits = s.kind() == WaitStmt || ast::child(s, EventControl).is_some();
                let inner = match s
                    .children()
                    .filter(|c| {
                        !ast::is_expr(c.kind())
                            && !matches!(c.kind(), EventControl | DelayControl | Name | Attribute)
                    })
                    .last()
                {
                    Some(b) => self.lower_stmt(env, &b, span),
                    None => Stmt::Null,
                };
                if !waits || self.timing.as_ref().is_none_or(|t| t == s) {
                    return inner;
                }
                self.diag(
                    Code::Unfollowed,
                    Some(span),
                    "wait inside an always block is not followed, when what comes after it runs is unknown",
                );
                Stmt::If {
                    cond: Expr {
                        kind: ExprKind::Opaque(Vec::new()),
                        width: 1,
                        signed: false,
                        span,
                    },
                    then_branch: Box::new(inner),
                    else_branch: None,
                    qualifier: Qualifier::None,
                }
            }
            _ => Stmt::Null,
        }
    }

    fn lower_assign(&mut self, env: &mut Env, x: &SyntaxNode, span: Span) -> Stmt {
        if let Some(counted) = self.assign_counter(env, x, span) {
            return counted;
        }
        match self.assignment_parts(env, x, span) {
            Some((lhs, rhs, blocking)) => Stmt::Assign {
                lhs,
                rhs,
                blocking,
                span,
            },
            None => Stmt::Null,
        }
    }

    /// LRM 10.6: `assign` and `force` drive their target until `deassign` and
    /// `release`, whatever else is assigned to it.
    fn lower_proc_assign(&mut self, env: &mut Env, s: &SyntaxNode, span: Span) -> Stmt {
        let name = ast::first_token(s).map(|t| t.text().to_string());
        let message = format!(
            "procedural '{}' is not followed, the value of its target is unknown",
            name.unwrap_or_default()
        );
        self.diag(Code::Unfollowed, Some(span), message);
        if self.timing.is_none() {
            return Stmt::Null;
        }
        let mut stmt = self.lower_assign(env, s, span);
        if let Stmt::Assign { rhs, .. } = &mut stmt {
            rhs.kind = ExprKind::Opaque(vec![rhs.clone()]);
        }
        stmt
    }

    /// The targets of an assignment, the value they take, and whether it is
    /// blocking.
    fn assignment_parts(
        &mut self,
        env: &Env,
        x: &SyntaxNode,
        span: Span,
    ) -> Option<(Vec<Expr>, Expr, bool)> {
        use SyntaxKind::*;
        let ex = ast::exprs(x);
        let (Some(l), Some(r)) = (ex.first(), ex.last()) else {
            return None;
        };
        if ex.len() < 2 {
            return None;
        }
        let op = ast::tokens(x)
            .map(|t| t.kind())
            .find(|k| is_assign_op(*k))
            .unwrap_or(Eq);
        let lhs = self.lower_lhs(env, l, span);
        let mut rhs = if matches!(op, Eq | Le) {
            self.lower_rhs(env, l, r, &lhs, span)
        } else {
            let width = lhs.iter().map(|e| e.width).fold(0, u32::saturating_add);
            settle(self.lower_operand(env, r, span), width)
        };
        if let (false, Some(bop)) = (matches!(op, Eq | Le), binary_op(op)) {
            let cur = self.lower_expr(env, l, span);
            let (width, signed, value) = if keeps_right(bop) {
                (cur.width, cur.signed, closed(rhs, 0))
            } else {
                let width = cur.width.max(rhs.width);
                let signed = cur.signed && rhs.signed;
                (width, signed, relax(rhs, width, signed))
            };
            rhs = Expr {
                width,
                signed,
                span,
                kind: ExprKind::Binary(bop, Box::new(cur), Box::new(value)),
            };
        }
        Some((lhs, rhs, op != Le))
    }

    pub(crate) fn lower_expr_stmt(&mut self, env: &mut Env, x: &SyntaxNode, span: Span) -> Stmt {
        match x.kind() {
            SyntaxKind::IncDecExpr => {
                if let Some(counted) = self.assign_counter(env, x, span) {
                    return counted;
                }
                let Some(t) = ast::exprs(x).into_iter().next() else {
                    return Stmt::Null;
                };
                let lhs = self.lower_lhs(env, &t, span);
                let cur = self.lower_expr(env, &t, span);
                Stmt::Assign {
                    lhs,
                    rhs: stepped(cur, x, span),
                    blocking: true,
                    span,
                }
            }
            SyntaxKind::AssignExpr => self.lower_assign(env, x, span),
            SyntaxKind::SystemCallExpr => match self.lower_readmem(env, x, span) {
                Some(s) => s,
                None => match self.lower_expr(env, x, span).kind {
                    ExprKind::Call(name, args) => Stmt::Call(name, args),
                    _ => Stmt::Null,
                },
            },
            SyntaxKind::CallExpr | SyntaxKind::NameExpr | SyntaxKind::MemberExpr => {
                self.lower_call_stmt(env, x, span)
            }
            // `void'(f(x))`
            SyntaxKind::CastExpr => match ast::exprs(x).last() {
                Some(call) if call.kind() == SyntaxKind::CallExpr => {
                    self.lower_call_stmt(env, call, span)
                }
                _ => Stmt::Null,
            },
            _ => Stmt::Null,
        }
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
                    Some(match &p.ty {
                        Some(ty) if yields_pattern(x) => self.lower_to(env, x, ty, span),
                        _ => self.lower_sized(env, x, span, width),
                    })
                }
                None => self.instances[first].default_of(&p.name).map(|v| Expr {
                    width: v.width(),
                    signed: v.is_signed(),
                    kind: ExprKind::Const(v.clone()),
                    span,
                }),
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
                    port: self.intern(&p.name),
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
            let port = self.intern(&port);
            out.push(Connection { port, expr, span });
        }
        for &id in ids {
            self.instances[id].connections = out.clone();
        }
    }
}
