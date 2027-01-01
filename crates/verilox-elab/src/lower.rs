// SPDX-License-Identifier: Apache-2.0
use std::rc::Rc;

use verilox_const::{Bit, LogicVec, MAX_WIDTH};
use verilox_diag::{Code, Diagnostic};
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::check::{min_bits, Res};
use crate::elab::{truth, Conn, Elab};
use crate::eval::{
    fills_context, initial, is_aggregate, is_assign_op, is_prefix, is_structure, select_elem,
    slice_ty, stream_parts, CastTo, Rest, Shape,
};
use crate::inline::{body_items, is_automatic, types_argument, Actual, Callee, Inlining};
use crate::ir::{
    BinaryOp, CaseKind, Connection, Edge, Event, Expr, ExprKind, Function, FunctionArg, Process,
    ProcessKind, Qualifier, SignalId, Stmt, UnaryOp,
};
use crate::pattern::target_pattern;
use crate::pulls::{filled, Pull, PullKind};
use crate::range::Range;
use crate::scope::{Env, Frame, FrameId, ItemUse, Sym};
use crate::ty::{dim_size, place, Base, Ty, Value, MAX_ELEMENTS};
use crate::unroll::{constant, effects, forget, guarded, join, roots, set_flag, Jumps};
use crate::{Direction, Instance, InstanceId, Joined, Port, SignalKind};

/// Most elements of an array that an `inside` compares one by one.
const MAX_SET_ELEMENTS: u32 = 1 << 12;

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
    slice_in(e, lsb, width, e.signed)
}

/// What element `k` of an array of `count` gates has at a terminal: LRM
/// 23.3.3.5, the last element takes the rightmost bit, and all share one bit.
pub(crate) fn terminal(e: &Expr, count: u32, k: u32) -> Expr {
    match e.width {
        1 => e.clone(),
        w if w == count => slice_expr(e, count - 1 - k, 1),
        _ => slice_expr(e, 0, 1),
    }
}

pub(crate) fn concat(parts: Vec<Expr>, span: Span) -> Expr {
    match <[Expr; 1]>::try_from(parts) {
        Ok([one]) => one,
        Err(parts) => Expr {
            width: parts.iter().map(|e| e.width).fold(0, u32::saturating_add),
            signed: false,
            span,
            kind: ExprKind::Concat(parts),
        },
    }
}

/// The items of a pattern as one value. One item alone keeps its own sign,
/// which decides what an operator in it does.
pub(crate) fn joined(parts: Vec<Expr>, signed: bool) -> ExprKind {
    match <[Expr; 1]>::try_from(parts) {
        Ok([one]) => match one.kind {
            ExprKind::Signal { .. } | ExprKind::Const(_) => one.kind,
            _ if one.signed == signed => one.kind,
            _ => ExprKind::Concat(vec![one]),
        },
        Err(parts) => ExprKind::Concat(parts),
    }
}

fn driver(target: Expr, rhs: Expr, span: Span, scope: &str) -> Process {
    let lhs = match target.kind {
        ExprKind::Concat(parts) => parts,
        _ => vec![target],
    };
    Process {
        kind: ProcessKind::Continuous,
        events: Vec::new(),
        implicit: false,
        body: Stmt::Assign {
            lhs,
            rhs,
            blocking: true,
            span,
        },
        scope: scope.to_string(),
        span,
    }
}

/// Whether a gate passes its first input on under a condition.
fn has_enable(kw: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        kw,
        KwBufif0
            | KwBufif1
            | KwNotif0
            | KwNotif1
            | KwNmos
            | KwRnmos
            | KwPmos
            | KwRpmos
            | KwCmos
            | KwRcmos
    )
}

/// The drivers of a gate, or of `width` gates side by side (LRM 28.4 to 28.9).
fn gate(
    kw: SyntaxKind,
    outs: Vec<Expr>,
    ins: &[Expr],
    width: u32,
    span: Span,
    scope: &str,
) -> Vec<Process> {
    use SyntaxKind::*;
    let expr = |kind| Expr {
        kind,
        width,
        signed: false,
        span,
    };
    let not = |e: Expr| expr(ExprKind::Unary(UnaryOp::Not, Box::new(e)));
    let Some((first, rest)) = ins.split_first() else {
        return Vec::new();
    };
    let first = first.clone();
    let fold = |op: BinaryOp| {
        let both = |a, b: &Expr| expr(ExprKind::Binary(op, Box::new(a), Box::new(b.clone())));
        rest.iter().fold(first.clone(), both)
    };
    let value = match kw {
        KwAnd => fold(BinaryOp::And),
        KwNand => not(fold(BinaryOp::And)),
        KwOr => fold(BinaryOp::Or),
        KwNor => not(fold(BinaryOp::Or)),
        KwXor => fold(BinaryOp::Xor),
        KwXnor => not(fold(BinaryOp::Xor)),
        KwBuf => first,
        KwNot => not(first),
        // LRM 28.6, 28.7, 28.9: a transistor passes its input on like a buffer
        // with an enable.
        kw if has_enable(kw) => {
            let Some(enable) = rest.first().cloned() else {
                return Vec::new();
            };
            let enable = match (kw, rest.get(1)) {
                (KwCmos | KwRcmos, Some(p)) => {
                    let p = expr(ExprKind::Unary(UnaryOp::LogNot, Box::new(p.clone())));
                    expr(ExprKind::Binary(
                        BinaryOp::LogOr,
                        Box::new(enable),
                        Box::new(p),
                    ))
                }
                _ => enable,
            };
            let on = match kw {
                KwNotif0 | KwNotif1 => not(first),
                _ => first,
            };
            let off = expr(ExprKind::Const(LogicVec::fill(width, Bit::Z)));
            let (a, b) = match kw {
                KwBufif0 | KwNotif0 | KwPmos | KwRpmos => (off, on),
                _ => (on, off),
            };
            expr(ExprKind::Cond(Box::new(enable), Box::new(a), Box::new(b)))
        }
        _ => expr(ExprKind::Opaque(ins.to_vec())),
    };
    outs.into_iter()
        .map(|o| driver(o, value.clone(), span, scope))
        .collect()
}

/// [`slice_expr`] of an operand in an expression of signedness `signed`,
/// which extends what is narrower inside it (LRM 11.8.2).
fn slice_in(e: &Expr, lsb: u32, width: u32, signed: bool) -> Expr {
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
            ExprKind::Unary(UnaryOp::Not, Box::new(slice_in(x, lsb, width, signed)))
        }
        ExprKind::Binary(
            op @ (BinaryOp::And | BinaryOp::Or | BinaryOp::Xor | BinaryOp::Xnor),
            a,
            b,
        ) if same(a) && same(b) => ExprKind::Binary(
            *op,
            Box::new(slice_in(a, lsb, width, signed)),
            Box::new(slice_in(b, lsb, width, signed)),
        ),
        ExprKind::Cond(c, a, b) if same(a) && same(b) => ExprKind::Cond(
            c.clone(),
            Box::new(slice_in(a, lsb, width, signed)),
            Box::new(slice_in(b, lsb, width, signed)),
        ),
        ExprKind::Binary(op @ (BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul), a, b)
            if lsb == 0 && same(a) && same(b) =>
        {
            ExprKind::Binary(
                *op,
                Box::new(slice_in(a, 0, width, signed)),
                Box::new(slice_in(b, 0, width, signed)),
            )
        }
        ExprKind::Binary(op @ (BinaryOp::Shl | BinaryOp::AShl), a, b) if lsb == 0 && same(a) => {
            ExprKind::Binary(*op, Box::new(slice_in(a, 0, width, signed)), b.clone())
        }
        ExprKind::Unary(op @ (UnaryOp::Neg | UnaryOp::Plus), x) if lsb == 0 && same(x) => {
            ExprKind::Unary(*op, Box::new(slice_in(x, 0, width, signed)))
        }
        _ => ExprKind::Slice {
            base: Box::new(Expr {
                signed: signed && e.signed,
                ..e.clone()
            }),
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

/// The bits that the widest of the literals in `e` that `lower_operand`
/// leaves with width 0 has.
fn unsized_width(e: &Expr) -> Option<u32> {
    let mut widest = None;
    e.visit(&mut |e| match &e.kind {
        ExprKind::Const(v) if e.width == 0 => widest = widest.max(Some(v.width())),
        _ => {}
    });
    widest
}

/// Gives the unsized literals in `e`, which `lower_operand` leaves with
/// width 0, the width of their context (LRM 5.7.1): `width`, or that of the
/// other operands when they are wider.
fn settle(e: Expr, width: u32) -> Expr {
    let Some(least) = unsized_width(&e) else {
        return e;
    };
    let width = width.max(e.width).max(least);
    let sub = |x: Box<Expr>| Box::new(settle(*x, width));
    use BinaryOp as B;
    let (kind, width) = match e.kind {
        ExprKind::Const(v) if e.width == 0 => {
            let signed = v.is_signed();
            let v = v.with_signed(true).resize(width).with_signed(signed);
            (ExprKind::Const(v), width)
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

/// Whether the value of `e` assigned to type `ty` takes its type from the
/// assignment: an assignment pattern or an array concatenation, also in a
/// `?:` branch.
pub(crate) fn takes_type(e: &SyntaxNode, ty: &Ty) -> bool {
    match e.kind() {
        SyntaxKind::AssignPatternExpr | SyntaxKind::TaggedExpr => true,
        SyntaxKind::ConcatExpr => !ty.unpacked.is_empty() && !ty.resizable,
        SyntaxKind::ParenExpr => ast::first_expr(e)
            .as_ref()
            .is_some_and(|x| takes_type(x, ty)),
        SyntaxKind::ConditionalExpr => ast::exprs(e)
            .collect::<Vec<_>>()
            .iter()
            .skip(1)
            .any(|x| takes_type(x, ty)),
        _ => false,
    }
}

/// Whether [`takes_type`] holds for some type.
fn may_take_type(e: &SyntaxNode) -> bool {
    match e.kind() {
        SyntaxKind::AssignPatternExpr | SyntaxKind::TaggedExpr | SyntaxKind::ConcatExpr => true,
        SyntaxKind::ParenExpr => ast::first_expr(e).as_ref().is_some_and(may_take_type),
        SyntaxKind::ConditionalExpr => ast::exprs(e)
            .collect::<Vec<_>>()
            .iter()
            .skip(1)
            .any(may_take_type),
        _ => false,
    }
}

/// Comparisons and logical operators, whose result is one bit and whose
/// operands do not take the width of the context (LRM 11.6.1).
pub(crate) fn is_relation(op: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        op,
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
}

fn one_bit_result(e: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    match e.kind() {
        BinaryExpr => ast::operator(e).is_some_and(is_relation),
        UnaryExpr => matches!(ast::operator(e), Some(Bang)),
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

/// The value a variable of type `ty` starts with.
pub(crate) fn starting(ty: &Ty, span: Span) -> Expr {
    match flatten(&initial(ty)).filter(|_| ty.has_defaults()) {
        Some(v) => Expr {
            width: v.width(),
            signed: false,
            span,
            kind: ExprKind::Const(v),
        },
        None => unset(ty, span),
    }
}

/// The bits of a variable of type `ty` that start with the default of a
/// structure member, from bit `lsb` on.
fn defaults(ty: &Ty, lsb: u32, out: &mut Vec<(u32, LogicVec)>) {
    if !ty.has_defaults() {
        return;
    }
    let elem = select_elem(ty);
    if let Some(&dim) = ty.unpacked.first() {
        for k in 0..dim_size(dim) {
            let at = k.saturating_mul(total_width(&elem));
            defaults(&elem, lsb.saturating_add(at), out);
        }
        return;
    }
    for m in ty.members.iter() {
        let at = lsb.saturating_add(m.offset);
        match m.default.as_ref().and_then(flatten) {
            Some(v) => out.push((at, v)),
            None => defaults(&m.ty, at, out),
        }
    }
}

/// LRM 11.4.14.1: a wider target takes a stream from its left and zeros on the
/// right, a narrower one its leftmost bits.
fn justified(stream: Expr, width: u32) -> Expr {
    let Some(pad) = width.checked_sub(stream.width).filter(|p| *p > 0) else {
        let above = stream.width.saturating_sub(width);
        return slice_expr(&stream, above, width.min(stream.width));
    };
    let span = stream.span;
    let zeros = Expr {
        kind: ExprKind::Const(LogicVec::zeros(pad)),
        width: pad,
        signed: false,
        span,
    };
    Expr {
        kind: ExprKind::Concat(vec![stream, zeros]),
        width,
        signed: false,
        span,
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
pub(crate) fn stepped(cur: Expr, e: &SyntaxNode, span: Span) -> Expr {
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

/// Whether a declaration without a lifetime makes static variables (LRM
/// 6.21) in code that may run more than once.
fn is_implicitly_static(decl: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    let mut around = decl.ancestors().skip(1).filter(|n| {
        matches!(
            n.kind(),
            ForStmt | ForeachStmt | WhileStmt | DoWhileStmt | RepeatStmt | ForeverStmt
        ) || matches!(
            n.kind(),
            FunctionDecl | TaskDecl | AlwaysConstruct | InitialConstruct | FinalConstruct
        )
    });
    let once = around
        .next()
        .is_some_and(|n| matches!(n.kind(), InitialConstruct | FinalConstruct));
    !once && !ast::has_token(decl, KwAutomatic) && !is_automatic(decl)
}

/// Whether the first statement after `decl` that uses the variable `name`
/// gives it a value.
fn is_set_first(decl: &SyntaxNode, name: &str) -> bool {
    use SyntaxKind::*;
    let uses = |n: &SyntaxNode| {
        let mut names = n.descendants().filter(|x| x.kind() == NameExpr);
        names.any(|x| ast::segments(&x).eq([name]))
    };
    let sets = |s: &SyntaxNode| match ast::exprs(s).collect::<Vec<_>>().as_slice() {
        [l, r] => l.kind() == NameExpr && uses(l) && !uses(r) && ast::has_token(s, Eq),
        _ => false,
    };
    let first = std::iter::successors(decl.next_sibling(), |s| s.next_sibling()).find(uses);
    first.is_some_and(|s| match s.kind() {
        AssignStmt => sets(&s),
        ForStmt => ast::children(&s, ForInit).any(|i| sets(&i)),
        _ => false,
    })
}

/// Whether `e` is a variable or net, or a select of one.
fn is_variable(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Signal { .. } | ExprKind::Dynamic { .. } => true,
        ExprKind::Local(_) | ExprKind::LocalBits { .. } => true,
        ExprKind::Slice { base, .. } | ExprKind::Select { base, .. } => is_variable(base),
        _ => false,
    }
}

/// `e` in an unsigned context, which reaches its operands (LRM 11.8.1).
fn unsigned(e: Expr) -> Expr {
    let sub = |x: Box<Expr>| Box::new(unsigned(*x));
    let kind = match e.kind {
        ExprKind::Binary(op, a, b) if keeps_right(op) => ExprKind::Binary(op, sub(a), b),
        ExprKind::Binary(op, a, b) if takes_context(op) => ExprKind::Binary(op, sub(a), sub(b)),
        ExprKind::Unary(op @ (UnaryOp::Plus | UnaryOp::Neg | UnaryOp::Not), a) => {
            ExprKind::Unary(op, sub(a))
        }
        ExprKind::Cond(c, a, b) => ExprKind::Cond(c, sub(a), sub(b)),
        ExprKind::Const(v) => ExprKind::Const(v.with_signed(false)),
        kind => return with_sign(Expr { kind, ..e }, false),
    };
    Expr {
        kind,
        signed: false,
        ..e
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

fn is_nonblocking(x: &SyntaxNode) -> bool {
    x.kind() == SyntaxKind::AssignStmt && ast::has_token(x, SyntaxKind::Le)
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
                width,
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

pub(crate) fn binary_op(k: SyntaxKind) -> Option<BinaryOp> {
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
    pull_type(&decl)
}

/// The value that the net type of a declaration pulls to.
pub(crate) fn pull_type(decl: &SyntaxNode) -> Option<bool> {
    let has = |k| ast::has_token(decl, k);
    match (has(SyntaxKind::KwTri0), has(SyntaxKind::KwTri1)) {
        (true, _) => Some(false),
        (_, true) => Some(true),
        _ => None,
    }
}

pub(crate) fn pull_name(high: bool) -> &'static str {
    match high {
        true => "tri1",
        false => "tri0",
    }
}

/// The value of an input port that an instance leaves open.
fn open_value(child: &Instance, port: &Port) -> Option<LogicVec> {
    let bit = match child.open_input(port)? {
        true => Bit::One,
        false => Bit::Zero,
    };
    let width = port.ty.as_ref().map_or(1, total_width);
    Some(LogicVec::fill(width.max(1), bit))
}

/// How an assignment, net declaration or gate with a drive strength below
/// `strong` gives way to other drivers (LRM 28.12).
fn weakness(node: &SyntaxNode) -> Option<PullKind> {
    use SyntaxKind::*;
    let strength = ast::child(node, Strength)?;
    let is_weak = |k| matches!(k, KwPull0 | KwPull1 | KwWeak0 | KwWeak1);
    let is_z = |k| matches!(k, KwHighz0 | KwHighz1);
    let kinds: Vec<SyntaxKind> = ast::tokens(&strength).map(|t| t.kind()).collect();
    let kinds: Vec<SyntaxKind> = kinds.into_iter().filter(|k| k.is_keyword()).collect();
    let gives_way = kinds.iter().any(|&k| is_weak(k) || is_z(k));
    gives_way.then(|| match kinds.iter().all(|&k| is_weak(k)) {
        true => PullKind::Always,
        false => PullKind::OneValue,
    })
}

/// The unbounded `$` side of a value range.
pub(crate) fn is_dollar(e: &SyntaxNode) -> bool {
    e.kind() == SyntaxKind::LiteralExpr && ast::token_kinds(e).next() == Some(SyntaxKind::Dollar)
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

/// A constant to select from.
fn const_place(value: &Value, ty: Ty, span: Span) -> Option<Target> {
    let width = total_width(&ty);
    let value = flatten(value).filter(|v| v.width() == width)?;
    Some(Target::Run {
        place: Expr {
            kind: ExprKind::Const(value),
            width,
            signed: false,
            span,
        },
        ty,
    })
}

impl Elab<'_> {
    /// The span of a node of the file being lowered.
    pub(crate) fn span_of(&self, n: &SyntaxNode) -> Option<Span> {
        match self.cur_unit {
            Some(u) => self.lib.span_in(u, n),
            None => self.lib.span(n),
        }
    }

    pub(crate) fn span_or(&self, n: &SyntaxNode, dflt: Span) -> Span {
        self.span_of(n).unwrap_or(dflt)
    }

    /// Lowers nodes of the file of `n`, which another file may refer to.
    fn in_unit_of<T>(&mut self, n: &SyntaxNode, lower: impl FnOnce(&mut Self) -> T) -> T {
        let saved = std::mem::replace(&mut self.cur_unit, self.lib.unit_of(n));
        let out = lower(self);
        self.cur_unit = saved;
        out
    }

    fn span_or_own(&mut self, n: &SyntaxNode, cur: InstanceId) -> Span {
        self.span_of(n).unwrap_or_else(|| self.own_span(cur))
    }

    /// Reports an expression whose value the IR does not have.
    fn not_followed(&mut self, e: &SyntaxNode, dflt: Span) {
        const SHOWN: usize = 40;
        if self.once {
            return;
        }
        let text = ast::text(e);
        let mut shown = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some((end, _)) = shown.char_indices().nth(SHOWN) {
            shown.truncate(end);
            shown += "...";
        }
        let span = self.span_or(e, dflt);
        self.unknown.insert(span);
        let message = format!("'{shown}' is not followed, its value is unknown");
        self.diag(Code::Unfollowed, Some(span), message);
    }

    pub(crate) fn opaque(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Expr {
        self.not_followed(e, dflt);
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
        let x = self.lower_operand(env, e, dflt);
        let limit = if width == 0 { x.width } else { width };
        self.lost_signs(env, e, &[&x], limit);
        closed(x, width)
    }

    /// Lowers the operand of a sign cast. Signs that are lost in it are not
    /// reported, as the bits they change may be cut off after the cast.
    fn lower_alone(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Expr {
        closed(self.lower_operand(env, e, dflt), 0)
    }

    /// Lowers an expression whose context is not known yet: literals that
    /// extend to its width, such as `'1` and `'hz`, are left for `settle`.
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
            return self.in_unit_of(&x, |me| match ty {
                // A typed formal casts its actual (LRM 11.12).
                Some(t) => {
                    let w = t.width().max(1);
                    let v = me.lower_sized(&at, &x, span, w);
                    isolate(with_sign(resize_expr(v, w), t.signed))
                }
                None => me.lower_operand(&at, &x, span),
            });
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
                Some(Value::Str(_)) if e.kind() == LiteralExpr => {
                    let own = self.shape(env, e);
                    Some(self.eval_at(env, e, own))
                }
                _ => None,
            };
            if let Some(v) = value {
                return Expr {
                    width: if fills_context(e, &v) { 0 } else { v.width() },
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
        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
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
            IncDecExpr => match sub.first() {
                Some(x) => match self.step_at_once(env, e, x, span) {
                    Some(value) => value,
                    None if is_prefix(e) => {
                        let x = self.lower_expr(env, x, dflt);
                        isolate(stepped(x, e, span))
                    }
                    None => self.lower_operand(env, x, dflt),
                },
                None => mk(ExprKind::Opaque(Vec::new()), 1, false),
            },
            // LRM 11.3.6: the value assigned, of the target's type. The
            // assignment runs before the statement, so this reads it.
            AssignExpr => match sub.first() {
                Some(target) => {
                    self.assign_at_once(env, e, span);
                    self.lower_operand(env, target, dflt)
                }
                None => self.opaque(env, e, dflt),
            },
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
                    let (a, b) = match op {
                        B::LogAnd | B::LogOr | B::Implies => {
                            let when = op != B::LogOr;
                            self.lower_under(closed(a, 0), when, |me| {
                                me.lower_operand(env, b, dflt)
                            })
                        }
                        _ => (a, self.lower_operand(env, b, dflt)),
                    };
                    let wider = a.width.max(b.width);
                    let least = |x| unsized_width(x).unwrap_or(0);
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
                            let wider = wider.max(least(&a)).max(least(&b));
                            let ordered = matches!(op, B::Lt | B::Le | B::Gt | B::Ge);
                            let width = if ordered { u32::MAX } else { wider };
                            self.lost_signs(env, e, &[&a, &b], width);
                            let side = |x| relax(settle(x, wider), wider, sg);
                            let (a, b) = (side(a), side(b));
                            self.fixed_compare(env, e, op, (&a, &b), sg);
                            (a, b, 1, false)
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
                    let (c, a) = self.lower_under(c, true, |me| me.lower_operand(env, a, dflt));
                    let (c, b) = self.lower_under(c, false, |me| me.lower_operand(env, b, dflt));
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
                    .and_then(|n| u32::try_from(n.max(0)).ok());
                match (n, sub.get(1)) {
                    (Some(n), Some(inner)) => {
                        let inner = self.lower_expr(env, inner, dflt);
                        let w = match n {
                            0 => 0,
                            n => inner.width.saturating_mul(n).max(1),
                        };
                        match w <= MAX_WIDTH {
                            true => mk(ExprKind::Replicate(n, Box::new(inner)), w, false),
                            false => mk(ExprKind::Opaque(vec![inner]), 1, false),
                        }
                    }
                    _ => {
                        if let Some(count) = sub.first() {
                            self.needs_constant(env, count);
                        }
                        self.opaque(env, e, dflt)
                    }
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
                        let ty = self.function_return_ty(&c.frames, &c.node);
                        let width = total_width(&ty).max(1);
                        let call = ExprKind::Call(name.unwrap_or(written), args);
                        return mk(call, width, ty.signed);
                    }
                    None => (written, self.call_args(env, e, dflt)),
                };
                let s = self.shape(env, e);
                mk(ExprKind::Call(name, args), s.width, s.signed)
            }
            SystemCallExpr => {
                let name = ast::first_text(e).unwrap_or_default();
                let args = match name {
                    "$signed" | "$unsigned" => {
                        let args = self.sys_args(e).into_iter();
                        let args = args.filter(|a| ast::is_expr(a.kind()));
                        args.map(|a| self.lower_alone(env, &a, dflt)).collect()
                    }
                    _ => self.call_args(env, e, dflt),
                };
                let s = self.shape(env, e);
                mk(ExprKind::Call(name.to_string(), args), s.width, s.signed)
            }
            CastExpr => self.lower_cast(env, e, &sub, dflt).unwrap_or_else(|| {
                if let Some(size) = e.children().next().filter(|x| ast::is_expr(x.kind())) {
                    self.needs_constant(env, &size);
                }
                self.opaque(env, e, dflt)
            }),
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
                let x = self.lower_alone(env, operand, dflt);
                Some(isolate(with_sign(x, signed)))
            }
            CastTo::Width(w) => {
                let x = self.lower_sized(env, operand, dflt, w);
                Some(isolate(resize_expr(x, w)))
            }
            CastTo::Ty(t) if takes_type(operand, &t) => {
                Some(isolate(self.lower_to(env, operand, &t, dflt)))
            }
            CastTo::Ty(t) if !t.unpacked.is_empty() => {
                let x = self.lower_expr(env, operand, dflt);
                (x.width == total_width(&t)).then(|| isolate(with_sign(x, false)))
            }
            CastTo::Ty(t) if t.is_integral() => {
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
        if items
            .iter()
            .any(|i| i.kind() == SyntaxKind::RangeExpr && ast::exprs(i).count() != 2)
        {
            return None;
        }
        let a = settle(self.lower_operand(env, a, dflt), common.width);
        // Every comparison happens at the common width and signedness.
        let (a_width, a_signed) = (a.width, a.signed);
        let item_value = |v: Expr| {
            let v = settle(v, common.width);
            let v = match a_signed && v.signed && !common.signed {
                true => unsigned(v),
                false => v,
            };
            let grows = is_open(&v) && v.width < common.width;
            match grows || a_width.max(v.width) < common.width {
                true => widen(v, common.width, common.signed),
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
                let bounds: Vec<SyntaxNode> = ast::exprs(item).collect();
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
                let values = match self.unpacked_ty(env, item) {
                    Some(ty) => self.lower_elements(env, item, &ty, dflt)?,
                    None => vec![self.lower_operand(env, item, dflt)],
                };
                for v in values {
                    let v = item_value(v);
                    let op = match &v.kind {
                        ExprKind::Const(c) if c.is_known() => BinaryOp::Eq,
                        _ => BinaryOp::WildEq,
                    };
                    hits.push(cmp(op, &a, v));
                }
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

    fn unpacked_ty(&mut self, env: &Env, e: &SyntaxNode) -> Option<Ty> {
        self.expr_ty(env, e).filter(|t| !t.unpacked.is_empty())
    }

    /// The elements of an unpacked array of type `ty` at every depth, the
    /// leftmost first.
    fn lower_elements(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        ty: &Ty,
        dflt: Span,
    ) -> Option<Vec<Expr>> {
        let all = self.lower_expr(env, e, dflt);
        let width = ty.width().max(1);
        if all.width != total_width(ty) {
            return None;
        }
        let count = all.width / width;
        if count > MAX_SET_ELEMENTS {
            let message = format!("'inside' does not follow an array of {count} elements");
            self.diag(Code::Unfollowed, Some(all.span), message);
            return None;
        }
        let element = |k| Expr {
            signed: ty.signed,
            ..slice_expr(&all, k * width, width)
        };
        Some((0..count).rev().map(element).collect())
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
        let actuals = self.actuals(env, &callee.frames, &formals, e);
        for (f, actual) in formals.iter().zip(actuals) {
            let width = total_width(&f.ty).max(1);
            let (env, x) = match &actual {
                Some(Actual::Given(x)) => (env, x),
                Some(Actual::Default(x, at)) => (at, x),
                None => {
                    out.push(no_bits(width, self.span_or(e, dflt)));
                    continue;
                }
            };
            out.push(
                if takes_type(x, &f.ty) || x.kind() == SyntaxKind::StreamingExpr {
                    self.lower_to(env, x, &f.ty, dflt)
                } else {
                    self.lower_sized(env, x, dflt, width)
                },
            );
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
                self.select_bounds(env, e);
                use Res::{Block, Blocks, InstArray, Instance};
                let found = self.resolve(env, e);
                if !matches!(
                    found,
                    Some(Instance(..) | InstArray { .. } | Block(..) | Blocks(..))
                ) {
                    let span = self.lib.span(e);
                    let is_name = found.is_none() && e.kind() == SyntaxKind::NameExpr;
                    let code = match is_name {
                        true => Code::Undeclared,
                        false => Code::Unfollowed,
                    };
                    let known = |d: &Diagnostic| d.code == code && Some(d.span) == span;
                    match is_name {
                        _ if self.diags.iter().any(known) => {}
                        true => self.undeclared(env, e),
                        false => self.not_followed(e, dflt),
                    }
                }
                let idx: Vec<Expr> = if e.kind() == SyntaxKind::SelectExpr {
                    ast::exprs(e)
                        .skip(1)
                        .map(|x| self.lower_expr(env, &x, dflt))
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

    /// A parameter, for a select at a run-time position.
    fn const_target(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Option<Target> {
        let ty = self.expr_ty(env, e)?;
        let value = self.try_const(env, e)?;
        const_place(&value, ty, self.span_or(e, dflt))
    }

    /// LRM 11.5.1: the bounds of a part-select and the width of an indexed
    /// one are constant.
    fn select_bounds(&mut self, env: &Env, e: &SyntaxNode) {
        use SyntaxKind::*;
        let skip = match e.kind() {
            SelectExpr if ast::has_token(e, Colon) => 1,
            SelectExpr if ast::has_token(e, PlusColon) || ast::has_token(e, MinusColon) => 2,
            _ => return,
        };
        for x in ast::exprs(e).collect::<Vec<_>>().iter().skip(skip) {
            self.needs_constant(env, x);
        }
    }

    fn target(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Option<Target> {
        use SyntaxKind::*;
        if let Some(ItemUse::Elem(a)) = crate::scope::item_use(env, e) {
            if let Some(place) = a.expr {
                return Some(Target::Run { place, ty: a.ty });
            }
        }
        if let Some((x, at)) = self.port_expr(env, e) {
            let own = self.port_expr_ty(&at, &x);
            let mut found = self.in_unit_of(&x, |me| me.target(&at, &x, dflt))?;
            if let (Some(own), Target::Bits { ty, .. } | Target::Run { ty, .. }) = (own, &mut found)
            {
                *ty = own;
            }
            return Some(found);
        }
        if let Some((sig, ty)) = self.shared_variable(env, e) {
            let width = total_width(&ty);
            return Some(Target::Bits {
                home: Home::Signal(sig),
                width,
                root: width,
                ty,
                lsb: 0,
            });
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
                        ty: Rc::unwrap_or_clone(ty),
                        lsb: 0,
                    })
                }
                _ => self.const_target(env, e, dflt),
            },
            ParenExpr => {
                let inner = ast::first_expr(e)?;
                self.target(env, &inner, dflt)
            }
            MemberExpr => {
                let base = ast::first_expr(e)?;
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
                                ty: Rc::unwrap_or_clone(ty),
                                lsb: 0,
                            })
                        }
                        // LRM 23.6: a parameter or enum constant of an instance.
                        Res::Const(Some((value, ty))) => {
                            const_place(&value, Ty::clone(&ty), self.span_or(e, dflt))
                        }
                        _ => None,
                    },
                }
            }
            SelectExpr => {
                let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                let span = self.span_or(e, dflt);
                let base = self.target(env, sub.first()?, dflt)?;
                let ty = match &base {
                    Target::Bits { ty, .. } | Target::Run { ty, .. } | Target::Outside { ty } => ty,
                    Target::Partly { .. } => return None,
                };
                let unpacked = !ty.unpacked.is_empty();
                let range = ty.unpacked.first().copied();
                let range = range.unwrap_or_else(|| ty.msb_lsb());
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
                        self.outside_select(env, e, range, true);
                        Picked::Fixed { lsb, width, ty }
                    }
                    Picked::Outside { ty } => {
                        self.outside_select(env, e, range, false);
                        Picked::Outside { ty }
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
            CallExpr | CastExpr | ConcatExpr | ReplicationExpr => {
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
        let of = |low: i64, count: i64| {
            let high = low.saturating_add(count - 1);
            match (range || part, left < right) {
                (false, _) => elem.clone(),
                (true, true) => slice_ty(ty, (low, high)),
                (true, false) => slice_ty(ty, (high, low)),
            }
        };
        // Only a constant expression: a call can return a value for an
        // unknown argument, through a `default` branch.
        let mut known = |x: Option<&SyntaxNode>| {
            let x = x?;
            let constant = self.is_const(env, x);
            let value = (constant || self.watched).then(|| self.size(env, x));
            value.filter(|_| constant)?.as_i64()
        };
        let (lo, count, low) = if range {
            let (a, b) = (known(sub.get(1))?, known(sub.get(2))?);
            (
                pos(a).min(pos(b)),
                a.abs_diff(b)
                    .try_into()
                    .ok()
                    .and_then(|d: i64| d.checked_add(1))?,
                a.min(b),
            )
        } else {
            let count = if part { known(sub.get(2))? } else { 1 };
            let count = Some(count).filter(|&c| c > 0)?;
            match known(sub.get(1)) {
                Some(i) => {
                    let last = match (part, up) {
                        (false, _) => i,
                        (_, true) => i.checked_add(count - 1)?,
                        (_, false) => i.checked_sub(count - 1)?,
                    };
                    (pos(i).min(pos(last)), count, i.min(last))
                }
                None if count > n => return None,
                None => {
                    let low = match (up, dir) {
                        (true, -1) | (false, 1) => count - 1,
                        _ => 0,
                    };
                    // Positions are computed in 64 bits, with room for more
                    // selects of the selected bits.
                    let first = (n - 1 - low).checked_sub(dir.checked_mul(left)?)?;
                    let bias = first.checked_mul(ew64)?;
                    if bias.unsigned_abs() > 1 << 62 {
                        return None;
                    }
                    return Some(Picked::Run {
                        index: sub.get(1)?.clone(),
                        stride: ew64 * dir,
                        bias,
                        width: u32::try_from(count).ok()?.saturating_mul(ew),
                        ty: of(0, count),
                    });
                }
            }
        };
        let widest = i64::from(MAX_WIDTH) / ew64.max(1);
        if count > widest.max(n) {
            return None;
        }
        if lo >= n || lo.checked_add(count)? <= 0 {
            return Some(Picked::Outside { ty: of(low, count) });
        }
        let bits = |n: i64| u32::try_from(n).ok().map(|n| n.saturating_mul(ew));
        let (from, to) = (lo.max(0), (lo + count).min(n));
        let (lsb, width, ty) = (bits(from)?, bits(to - from)?, of(low, count));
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
        if target_pattern(l).is_some() {
            return self.lower_to_pattern(env, l, r, width, dflt);
        }
        if may_take_type(r) && lhs.len() == 1 {
            if let Some(ty) = self.expr_ty(env, l).filter(|ty| takes_type(r, ty)) {
                return self.lower_to(env, r, &ty, dflt);
            }
        }
        if width > 0
            && width <= verilox_const::MAX_WIDTH
            && l.kind() != SyntaxKind::StreamingExpr
            && matches!(
                self.try_const(env, r),
                Some(Value::Logic(_) | Value::Real(_))
            )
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
                return justified(v, width);
            }
        }
        let value = self.lower_sized(env, r, dflt, width);
        if l.kind() == SyntaxKind::StreamingExpr && value.width > width && width > 0 {
            // LRM 11.4.14.3: the stream takes the leftmost bits.
            return slice_expr(&value, value.width - width, width);
        }
        value
    }

    /// LRM 10.9: an assignment pattern assigned to type `ty` as one
    /// concatenation, most significant first. Unpacked arrays put their
    /// leftmost element in the highest bits. `None` for unions.
    fn lower_pattern(&mut self, env: &Env, e: &SyntaxNode, ty: &Ty, dflt: Span) -> Option<Expr> {
        let span = self.span_or(e, dflt);
        let items = self.pattern_items(env, e, ty);
        let rest = &items.rest;
        let only_rest = items.positional.is_empty() && items.keyed.is_empty();
        let mut parts = Vec::new();
        if let Some(&(l, r)) = ty.unpacked.first() {
            let elem = select_elem(ty);
            let n = dim_size((l, r));
            if only_rest {
                let one = self.lower_rest(env, rest, &elem, dflt);
                parts.push(replicate(one, n, span));
            } else {
                if u64::from(n) > MAX_ELEMENTS {
                    return None;
                }
                let mut slots: Vec<Option<SyntaxNode>> = vec![None; n as usize];
                for (slot, x) in slots.iter_mut().zip(&items.positional) {
                    *slot = Some(x.clone());
                }
                for (k, x) in &items.keyed {
                    let Some(i) = self.eval_self(env, k).as_i64() else {
                        continue;
                    };
                    if let Some(slot) = place((l, r), i).and_then(|o| slots.get_mut(o)) {
                        *slot = Some(x.clone());
                    }
                }
                for slot in slots {
                    parts.push(match slot {
                        Some(x) => self.lower_to(env, &x, &elem, dflt),
                        None => self.lower_rest(env, rest, &elem, dflt),
                    });
                }
            }
        } else if is_structure(ty) {
            if ty.base == Base::Union {
                return None;
            }
            let by_name = items.by_member(ty);
            let mut members: Vec<_> = ty.members.iter().enumerate().collect();
            members.sort_by_key(|(_, m)| std::cmp::Reverse(m.offset));
            for (k, m) in members {
                let x = by_name[k].or(items.positional.get(k));
                parts.push(match x {
                    Some(x) => self.lower_to(env, x, &m.ty, dflt),
                    None => self.lower_rest(env, rest, &m.ty, dflt),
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
            if only_rest {
                let one = self.lower_rest(env, rest, &elem, dflt);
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
                    parts.push(match src {
                        Some(x) => self.lower_to(env, &x, &elem, dflt),
                        None => self.lower_rest(env, rest, &elem, dflt),
                    });
                }
            }
        }
        let width = parts.iter().map(|p| p.width).fold(0, u32::saturating_add);
        if width != total_width(ty) {
            return None;
        }
        let signed = ty.signed && ty.unpacked.is_empty();
        Some(Expr {
            kind: joined(parts, signed),
            width,
            signed,
            span,
        })
    }

    /// What a pattern gives an element or member it does not name; see
    /// `eval_rest`.
    fn lower_rest(&mut self, env: &Env, rest: &Rest, ty: &Ty, dflt: Span) -> Expr {
        let first = rest.values().next();
        let span = first.map_or(dflt, |x| self.span_or(x, dflt));
        if rest.values().all(|x| self.is_typed_const(env, x)) {
            let width = total_width(ty);
            if let Some(v) = flatten(&self.eval_rest(env, rest, ty)).filter(|v| v.width() == width)
            {
                return Expr {
                    width,
                    signed: ty.signed && ty.unpacked.is_empty(),
                    span,
                    kind: ExprKind::Const(v),
                };
            }
        }
        if let Some(x) = self.rest_item(env, rest, ty) {
            return self.lower_to(env, &x, ty, dflt);
        }
        if !is_aggregate(ty) {
            return unset(ty, span);
        }
        let elem = select_elem(ty);
        if let Some(&dim) = ty.unpacked.first().or(ty.packed.first()) {
            let one = self.lower_rest(env, rest, &elem, dflt);
            return replicate(one, dim_size(dim), span);
        }
        let mut members: Vec<_> = ty.members.iter().collect();
        members.sort_by_key(|m| std::cmp::Reverse(m.offset));
        let parts: Vec<Expr> = members
            .into_iter()
            .map(|m| self.lower_rest(env, rest, &m.ty, dflt))
            .collect();
        Expr {
            width: parts.iter().map(|p| p.width).fold(0, u32::saturating_add),
            signed: false,
            span,
            kind: ExprKind::Concat(parts),
        }
    }

    /// A value converted to type `ty` as an assignment converts it; a pattern
    /// or array concatenation, also one in a `?:` branch, takes the type
    /// (LRM 10.9, 10.10).
    pub(crate) fn lower_to(&mut self, env: &Env, x: &SyntaxNode, ty: &Ty, dflt: Span) -> Expr {
        let width = total_width(ty).max(1);
        if width <= MAX_WIDTH && self.is_typed_const(env, x) {
            if let Some(v) = flatten(&self.eval_to(env, x, ty)).filter(|v| v.width() == width) {
                return Expr {
                    width,
                    signed: v.is_signed(),
                    kind: ExprKind::Const(v),
                    span: self.span_or(x, dflt),
                };
            }
        }
        match x.kind() {
            SyntaxKind::TaggedExpr => return self.lower_tagged(env, x, ty, dflt),
            SyntaxKind::AssignPatternExpr => {
                return match self.lower_pattern(env, x, ty, dflt) {
                    Some(e) => e,
                    None => self.opaque(env, x, dflt),
                };
            }
            SyntaxKind::StreamingExpr => {
                if let Some(v) = self.lower_stream(env, x, dflt) {
                    return with_sign(justified(v, width), ty.signed);
                }
            }
            SyntaxKind::ConcatExpr if takes_type(x, ty) => {
                return match self.lower_array_concat(env, x, ty, dflt) {
                    Some(e) => e,
                    None => self.opaque(env, x, dflt),
                };
            }
            SyntaxKind::ParenExpr | SyntaxKind::ConditionalExpr if takes_type(x, ty) => {
                match ast::exprs(x).collect::<Vec<_>>().as_slice() {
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
        let e = resize_expr(self.lower_sized(env, x, dflt, width), width);
        if ty.unpacked.is_empty() {
            with_sign(e, ty.signed)
        } else {
            e
        }
    }

    pub(crate) fn lower_lhs(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Vec<Expr> {
        if let Some((x, at)) = self.port_expr(env, e) {
            return self.in_unit_of(&x, |me| me.lower_lhs(&at, &x, dflt));
        }
        let places = match e.kind() {
            SyntaxKind::ConcatExpr | SyntaxKind::ParenExpr => {
                return ast::exprs(e)
                    .collect::<Vec<_>>()
                    .iter()
                    .flat_map(|x| self.lower_lhs(env, x, dflt))
                    .collect()
            }
            SyntaxKind::StreamingExpr => match self.stream_target(env, e, dflt) {
                Some(parts) => return parts,
                None => vec![self.lower_expr(env, e, dflt)],
            },
            SyntaxKind::SelectExpr => {
                let (s, span) = (self.shape(env, e), self.span_or(e, dflt));
                match self.target(env, e, dflt) {
                    Some(target) => target.pieces(s, span),
                    None => {
                        self.select_bounds(env, e);
                        vec![self.lower_expr(env, e, dflt)]
                    }
                }
            }
            _ => match target_pattern(e) {
                Some(pattern) => {
                    return ast::exprs(&pattern)
                        .collect::<Vec<_>>()
                        .iter()
                        .flat_map(|x| self.lower_lhs(env, x, dflt))
                        .collect()
                }
                None => vec![self.lower_expr(env, e, dflt)],
            },
        };
        if !places.iter().all(is_variable) {
            self.constant_target(env, e);
        }
        places
    }

    /// The value assigned to the targets in a pattern, which have the widths
    /// of its elements (LRM 10.9).
    fn lower_to_pattern(
        &mut self,
        env: &Env,
        l: &SyntaxNode,
        r: &SyntaxNode,
        width: u32,
        dflt: Span,
    ) -> Expr {
        let ty = match l.kind() {
            SyntaxKind::CastExpr => self.expr_ty(env, l),
            _ => None,
        };
        let value = match ty {
            Some(ty) => self.lower_to(env, r, &ty, dflt),
            None => self.lower_expr(env, r, dflt),
        };
        if value.width == width {
            return value;
        }
        let span = self.span_or(l, dflt);
        let message = "assignment pattern with targets of other widths than the value is not \
                       followed, what they get is unknown";
        self.diag(Code::Unfollowed, Some(span), message);
        Expr {
            width,
            signed: false,
            span,
            kind: ExprKind::Opaque(vec![value]),
        }
    }

    /// The targets of a streaming concatenation (LRM 11.4.14.3): with `<<`,
    /// its slices from the rightmost one on take the bits of the value from
    /// the left.
    fn stream_target(&mut self, env: &Env, e: &SyntaxNode, dflt: Span) -> Option<Vec<Expr>> {
        let (items, size) = stream_parts(e)?;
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
        let size = self.slice_size(env, size.as_ref())?;
        let total = parts.iter().map(|p| p.width).fold(0, u32::saturating_add);
        if total > verilox_const::MAX_WIDTH {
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
        let (items, size) = stream_parts(e)?;
        let mut parts = Vec::new();
        for x in &items {
            if !self.expr_ty(env, x).is_none_or(|t| t.is_integral()) {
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
        let size = self.slice_size(env, size.as_ref())?;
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
            implicit: false,
            body,
            scope: scope.clone(),
            span,
        };
        match node.kind() {
            ContinuousAssign => ast::children(node, AssignItem)
                .filter_map(|ai| {
                    let ex: Vec<SyntaxNode> = ast::exprs(&ai).collect();
                    let (l, r) = (ex.first()?, ex.get(1)?);
                    let span = self.span_or(&ai, dflt);
                    let lhs = self.lower_lhs(env, l, span);
                    let rhs = self.lower_rhs(env, l, r, &lhs, span);
                    let weak = weakness(node).map(|kind| Pull::new(cur, span, kind));
                    self.pulls.extend(weak);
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
                let decl = node.parent().filter(|_| kind == ProcessKind::Continuous);
                let weak = decl.and_then(|d| weakness(&d));
                self.pulls
                    .extend(weak.map(|kind| Pull::new(cur, dflt, kind)));
                // The type of the net pulls it beside the value that it has.
                let pulled = pull(node).map(|high| {
                    // The value of the net has the place of its name.
                    let decl = node.parent().filter(|_| ast::has_expr(node));
                    let span = decl.map_or(dflt, |d| self.span_or(&d, dflt));
                    self.pulls.push(Pull::new(cur, span, PullKind::Always));
                    let value = filled(total_width(&ty).max(1), Bit::from(high), span);
                    let body = Stmt::Assign {
                        lhs: lhs.clone(),
                        rhs: value,
                        blocking: true,
                        span,
                    };
                    continuous(body, span)
                });
                if pulled.is_some() && !ast::has_expr(node) {
                    return Vec::from_iter(pulled);
                }
                let rhs = match (ast::last_expr(node).as_ref(), supply(node)) {
                    (Some(r), _) if takes_type(r, &ty) || kind == ProcessKind::Initial => {
                        self.lower_to(env, r, &ty, dflt)
                    }
                    (Some(r), _) => self.lower_sized(env, r, dflt, total_width(&ty)),
                    (None, Some(high)) => filled(total_width(&ty).max(1), Bit::from(high), dflt),
                    (None, None) => {
                        let mut parts = Vec::new();
                        defaults(&ty, 0, &mut parts);
                        let mk = |kind, width| Expr {
                            kind,
                            width,
                            signed: false,
                            span: dflt,
                        };
                        let assigns = parts.into_iter().map(|(lsb, v)| Stmt::Assign {
                            lhs: vec![mk(ExprKind::Signal { signal: sig, lsb }, v.width())],
                            rhs: mk(ExprKind::Const(v.clone()), v.width()),
                            blocking: true,
                            span: dflt,
                        });
                        let assigns: Vec<Stmt> = assigns.collect();
                        if assigns.is_empty() {
                            return Vec::new();
                        }
                        let body = continuous(Stmt::Block(assigns), dflt);
                        return vec![Process { kind, ..body }];
                    }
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
                let assign = Process { kind, ..assign };
                [assign].into_iter().chain(pulled).collect()
            }
            GateInstantiation => self.lower_gates(env, node, dflt, &scope),
            HierInstance => self.lower_primitive(env, node, dflt, &scope),
            NonAnsiPort => {
                let (name, inner) = ast::listed_port(node);
                let port = self.instances[cur].port(&name).map(|p| p.direction);
                let signal = self.instances[cur]
                    .signals
                    .iter()
                    .position(|s| s.name == name);
                let (Some(x), Some(dir), Some(at)) = (inner, port, signal) else {
                    return Vec::new();
                };
                let ty = self.instances[cur].signals[at].ty.clone();
                let own = Expr {
                    kind: ExprKind::Signal {
                        signal: SignalId::new(cur, at),
                        lsb: 0,
                    },
                    width: total_width(&ty),
                    signed: ty.signed && ty.unpacked.is_empty(),
                    span: dflt,
                };
                if dir == Direction::InOut {
                    let nets = self.lower_lhs(env, &x, dflt);
                    self.instances[cur].joined.push(Joined {
                        sides: [vec![own], nets],
                        span: dflt,
                    });
                    return Vec::new();
                }
                let (lhs, rhs) = match dir {
                    Direction::In => (self.lower_lhs(env, &x, dflt), own),
                    _ => (vec![own], self.lower_expr(env, &x, dflt)),
                };
                let assign = Stmt::Assign {
                    lhs,
                    rhs,
                    blocking: true,
                    span: dflt,
                };
                vec![continuous(assign, dflt)]
            }
            NetAlias => {
                let nets: Vec<SyntaxNode> = ast::exprs(node).collect();
                let nets = nets.iter().map(|n| self.lower_lhs(env, n, dflt));
                let nets: Vec<Vec<Expr>> = nets.collect();
                if nets.iter().all(|n| self.are_nets(cur, n)) {
                    let pairs = nets.iter().zip(nets.iter().skip(1));
                    self.instances[cur]
                        .joined
                        .extend(pairs.map(|(a, b)| Joined {
                            sides: [a.clone(), b.clone()],
                            span: dflt,
                        }));
                    return Vec::new();
                }
                self.diag(
                    Code::Unfollowed,
                    Some(dflt),
                    "'alias' connects both ways, only the way to the net on the left is followed",
                );
                let nets: Vec<SyntaxNode> = ast::exprs(node).collect();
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
                let kind = match ast::token_kinds(node).next() {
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
                let control = ast::child(&timing, EventControl);
                let waits = control.is_some();
                if let Some(ec) = control {
                    events = self.lower_events(env, &ec, dflt);
                    enable = self.event_enable(env, &ec, dflt);
                    if timing == stmt {
                        if let Some(inner) = stmt
                            .children()
                            .find(|c| !matches!(c.kind(), EventControl | DelayControl | Attribute))
                        {
                            stmt = inner;
                        }
                    }
                }
                self.once = matches!(kind, ProcessKind::Initial | ProcessKind::Final);
                self.timing = (!self.once).then_some(timing);
                let mut e = env.clone();
                self.jumps = Jumps::default();
                self.inlining = Inlining::default();
                self.statics.clear();
                let logic_left = self.unroll_left;
                if self.once {
                    self.unroll_left = self.once_left;
                }
                let mut body = self.lower_stmt(&mut e, &stmt, dflt);
                if self.once {
                    self.once_left = self.unroll_left;
                    self.unroll_left = logic_left;
                }
                let clocked = events.iter().any(|e: &Event| e.edge != Edge::Any);
                let initial = self.keep_statics(&mut body, clocked, &scope);
                self.timing = None;
                self.once = false;
                if let Some(cond) = enable {
                    body = Stmt::If {
                        cond,
                        then_branch: Box::new(body),
                        else_branch: None,
                        qualifier: Qualifier::None,
                    };
                }
                let process = Process {
                    kind,
                    implicit: kind == ProcessKind::Always && waits && events.is_empty(),
                    events,
                    body,
                    scope,
                    span: dflt,
                };
                std::iter::once(process).chain(initial).collect()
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
            if let Some(c) = ast::nth_expr(ev, 1).as_ref() {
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
            if let Some(x) = ast::first_expr(&ev).as_ref() {
                let mut expr = self.lower_expr(env, x, dflt);
                // LRM 9.4.2: an edge is one of the least significant bit.
                if edge != Edge::Any && expr.width > 1 {
                    expr = slice_expr(&expr, 0, 1);
                }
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

    /// Reports terminals with neither one bit nor a bit for each gate.
    pub(crate) fn check_terminals<'e>(
        &mut self,
        terminals: impl Iterator<Item = &'e Expr>,
        count: u32,
    ) {
        let fits = |e: &&Expr| match &e.kind {
            _ if e.width == 1 || e.width == count => true,
            ExprKind::Const(v) => min_bits(v) <= 1,
            _ => false,
        };
        for e in terminals.filter(|e| !fits(e)) {
            let gates = match count {
                1 => "a gate".to_string(),
                n => format!("a gate array of {n}"),
            };
            let message = format!("a terminal of {gates} is connected to {} bits", e.width);
            self.diag(Code::PortWidth, Some(e.span), message);
        }
    }

    /// Whether all of `nets` are bits at fixed places of nets of instance `id`.
    fn are_nets(&self, id: InstanceId, nets: &[Expr]) -> bool {
        fn all(e: &Expr, is: &impl Fn(SignalId) -> bool) -> bool {
            match &e.kind {
                ExprKind::Signal { signal, .. } => is(*signal),
                ExprKind::Concat(parts) => parts.iter().all(|e| all(e, is)),
                _ => false,
            }
        }
        let is_net = |s: SignalId| {
            let signal = self.instances[id].signals.get(s.index());
            s.instance() == id && signal.is_some_and(|s| s.kind == SignalKind::Net)
        };
        nets.iter().all(|e| all(e, &is_net))
    }

    fn lower_gates(
        &mut self,
        env: &Env,
        node: &SyntaxNode,
        dflt: Span,
        scope: &str,
    ) -> Vec<Process> {
        use SyntaxKind::*;
        let Some(kw) = ast::token_kinds(node).next() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for gi in ast::children(node, GateInstance) {
            let span = self.span_or(&gi, dflt);
            let args: Vec<SyntaxNode> = match ast::child(&gi, ArgList) {
                Some(l) => l.children().flat_map(|a| ast::exprs(&a)).collect(),
                None => ast::exprs(&gi).collect(),
            };
            let outputs = match kw {
                KwBuf | KwNot => args.len().saturating_sub(1),
                _ => 1,
            };
            let Some((outs, ins)) = args.split_at_checked(outputs) else {
                continue;
            };
            let outs: Vec<Expr> = outs
                .iter()
                .map(|a| concat(self.lower_lhs(env, a, span), span))
                .collect();
            if let (KwTran | KwRtran, [a], [b]) = (kw, outs.as_slice(), ins) {
                let sides = [vec![a.clone()], self.lower_lhs(env, b, span)];
                let count = self.array_indices(env, &gi).map_or(1, |v| v.len()).max(1) as u32;
                let id = self.current();
                let id = id.filter(|&id| sides.iter().all(|s| self.are_nets(id, s)));
                if let Some(id) = id {
                    let sides = sides.map(|s| concat(s, span));
                    self.check_terminals(sides.iter(), count);
                    let gates = (0..count).map(|k| Joined {
                        sides: sides.each_ref().map(|s| vec![terminal(s, count, k)]),
                        span,
                    });
                    let whole = sides.iter().all(|s| s.width == count);
                    if whole {
                        let sides = sides.map(|s| vec![s]);
                        self.instances[id].joined.push(Joined { sides, span });
                    } else {
                        let gates: Vec<_> = gates.collect();
                        self.instances[id].joined.extend(gates);
                    }
                    continue;
                }
            }
            let ins: Vec<Expr> = ins.iter().map(|a| self.lower_expr(env, a, span)).collect();
            if matches!(kw, KwPullup | KwPulldown) {
                let level = Bit::from(kw == KwPullup);
                for o in outs {
                    let kind = weakness(node).unwrap_or(PullKind::Always);
                    let id = self.current();
                    self.pulls.extend(id.map(|id| Pull::new(id, span, kind)));
                    let value = filled(o.width, level, span);
                    out.push(driver(o, value, span, scope));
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
            let weak = self.current().zip(weakness(node));
            self.pulls
                .extend(weak.map(|(id, kind)| Pull::new(id, span, kind)));
            let gates = self.array_indices(env, &gi).map_or(1, |v| v.len());
            let count = gates.max(1) as u32;
            let terminals = || outs.iter().chain(&ins);
            // Gates whose bits do not depend on each other are written as one
            // when each terminal has a bit for each gate.
            let bitwise = matches!(
                kw,
                KwAnd | KwNand | KwOr | KwNor | KwXor | KwXnor | KwBuf | KwNot
            );
            if bitwise && terminals().all(|e| e.width == count) {
                out.extend(gate(kw, outs, &ins, count, span, scope));
                continue;
            }
            self.check_terminals(terminals(), count);
            for k in 0..count {
                let of = |v: &[Expr]| v.iter().map(|e| terminal(e, count, k)).collect::<Vec<_>>();
                out.extend(gate(kw, of(&outs), &of(&ins), 1, span, scope));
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
                        let Some(n) = ast::name_of(&d).filter(|n| !types_argument(c, n)) else {
                            continue;
                        };
                        let Some(Sym::Signal { ty, .. }) = self.lookup(env, &n) else {
                            continue;
                        };
                        let keeps = self.keeps_value(env, c, &n);
                        let own = self.is_static_of_process(c) || self.is_shared(c, &n);
                        if own {
                            let init = ast::last_expr(&d).filter(|_| keeps);
                            let init = init.map(|x| self.lower_to(env, &x, &ty, span));
                            let at = self.span_or(&d, span);
                            self.declare_static(env, &n, &ty, at, init);
                        }
                        let place = Expr {
                            width: total_width(&ty).max(1),
                            signed: ty.signed,
                            span,
                            kind: ExprKind::Local(env.local_name(&n)),
                        };
                        if keeps {
                            if !own {
                                let message = format!(
                                    "static variable '{n}' is not followed, the value it has from before is unknown"
                                );
                                self.diag(Code::Unfollowed, self.lib.span(c), message);
                                out.push(forget(place, span));
                            }
                            continue;
                        }
                        let assign = |rhs| Stmt::Assign {
                            lhs: vec![place.clone()],
                            rhs,
                            blocking: true,
                            span,
                        };
                        let Some(init) = ast::last_expr(&d) else {
                            let fixed = ty.has_defaults() && !self.changes_later(env, c, &n);
                            if self.declares_unset(c) || fixed {
                                out.push(assign(starting(&ty, span)));
                            }
                            continue;
                        };
                        let outer = self.start_statement();
                        let rhs = self.lower_to(env, &init, &ty, span);
                        out.extend(self.end_statement(outer));
                        out.push(assign(rhs));
                        out.extend(self.lower_effects(env, &init, true, span));
                    }
                }
                ParamDecl => self.local_param(env, c),
                TypedefDecl => self.local_typedef(env, c),
                ImportDecl | LetDecl => self.local_names(env, c),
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

    /// Whether the value the variable `name` has at its declaration `decl` is
    /// one from before: LRM 6.21 initializes a static variable only once.
    fn keeps_value(&mut self, env: &Env, decl: &SyntaxNode, name: &str) -> bool {
        let declared = ast::children(decl, SyntaxKind::Declarator)
            .find(|d| ast::name_of(d).as_deref() == Some(name));
        let init = declared.and_then(|d| ast::last_expr(&d));
        let explicit = ast::has_token(decl, SyntaxKind::KwStatic);
        let Some(init) = init.filter(|_| explicit || is_implicitly_static(decl)) else {
            return false;
        };
        let changes = self.changes_later(env, decl, name);
        let kept = (changes || !self.is_const(env, &init)) && !is_set_first(decl, name);
        // The dataflow reports an initializer of its own that reads a signal.
        let reported = !changes && self.is_static_of_process(decl);
        if kept && !explicit && !reported {
            let message = format!(
                "variable '{name}' is static without 'automatic', its initializer runs only once"
            );
            self.diag(Code::InitOnce, self.lib.span(decl), message);
        }
        kept
    }

    /// Whether the block around the declaration `decl` assigns to `name`.
    fn changes_later(&mut self, env: &Env, decl: &SyntaxNode, name: &str) -> bool {
        let others = decl.parent().into_iter().flat_map(|b| b.children());
        others
            .filter(|s| s != decl)
            .any(|s| self.all_changed(env, &s).contains(name))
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
            .rfind(|f| f.name == general)
            .map(|f| &f.body);
        if !body.is_some_and(has_loop) {
            return Some(general);
        }
        let def_env = Env {
            frames: frames.clone(),
            ..Env::default()
        };
        let formals = self.formals(&def_env, &node);
        let actuals = self.actuals(env, &frames, &formals, e);
        let assigned = self.all_changed(&def_env, &node);
        let mut known = Vec::new();
        for (f, actual) in formals.into_iter().zip(&actuals) {
            let (env, x) = match actual {
                Some(Actual::Given(x)) => (env, x),
                Some(Actual::Default(x, at)) => (at, x),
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
            .map(|(n, _, v)| format!("{n}={}", v.key()))
            .collect();
        let id = (cur, node.clone(), frames.clone(), values.join(","));
        if let Some(key) = self.lowered_fns.get(&id) {
            return Some(key.clone());
        }
        let mut key = name.to_string();
        let first = (cur, key.clone());
        let mut n = self.fn_names.get(&first).copied().unwrap_or(0);
        while self.fn_names.contains_key(&(cur, key.clone())) {
            n += 1;
            key = format!("{name}#{n}");
        }
        self.fn_names.insert((cur, key.clone()), 1);
        if n > 1 {
            self.fn_names.insert(first, n);
        }
        self.lowered_fns.insert(id, key.clone());
        self.note_call(node, &frames);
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
            let (ty, id) = (f.ty.clone().into(), None);
            frame.names.insert(f.name.clone(), Sym::Signal { ty, id });
        }
        for (n, ty, value) in known {
            frame.names.insert(n, Sym::constant(value, ty));
        }
        frame.names.insert(
            result.clone(),
            Sym::Signal {
                ty: ret.clone().into(),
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
        self.inlining.alone = true;
        let span = self.span_or_own(f, cur);
        let mut body = self.block_items(&mut env, &body_items(f), span);
        if (!ret.four_state || ret.has_defaults()) && ret.width() > 0 {
            body.insert(
                0,
                Stmt::Assign {
                    lhs: vec![Expr {
                        width: total_width(&ret).max(1),
                        signed: ret.signed,
                        span,
                        kind: ExprKind::Local(result.clone()),
                    }],
                    rhs: starting(&ret, span),
                    blocking: true,
                    span,
                },
            );
        }
        let body = Stmt::Block(body);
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
            _ => self.lower_statement(env, s, span),
        }
    }

    /// A `case` on a type (LRM 6.23) or on a constant string or real number:
    /// only the item that is taken.
    fn lower_constant_case(
        &mut self,
        env: &mut Env,
        s: &SyntaxNode,
        selector: &SyntaxNode,
        span: Span,
    ) -> Stmt {
        let labels = ast::children(s, SyntaxKind::CaseItem).flat_map(|i| ast::exprs(&i));
        let value = self.case_selector(env, selector, labels);
        let kind = case_kind(s);
        let mut taken = None;
        for item in ast::children(s, SyntaxKind::CaseItem) {
            if ast::has_token(&item, SyntaxKind::KwDefault) {
                taken = taken.or(Some(item));
                continue;
            }
            let labels: Vec<SyntaxNode> = ast::exprs(&item).collect();
            if labels.iter().any(|x| self.case_hit(env, &value, x, kind)) {
                taken = Some(item);
                break;
            }
        }
        let body = taken.and_then(|item| {
            item.children()
                .filter(|c| !ast::is_expr(c.kind()) && c.kind() != SyntaxKind::Attribute)
                .last()
        });
        body.map_or(Stmt::Null, |b| self.lower_stmt(env, &b, span))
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
                let block = ast::first_expr(s).as_ref().map(ast::path_segments);
                block
                    .and_then(|mut b| b.pop())
                    .and_then(|b| self.lower_disable(&b, span))
                    .unwrap_or_else(|| Stmt::Call("disable".into(), Vec::new()))
            }
            ReturnStmt => {
                let value = ast::first_expr(s).map(|x| match self.fn_result.clone() {
                    Some(ty) if takes_type(&x, &ty) || x.kind() == StreamingExpr => {
                        self.lower_to(env, &x, &ty, span)
                    }
                    ty => {
                        let width = ty.as_ref().map_or(0, total_width);
                        self.lower_sized(env, &x, span, width)
                    }
                });
                if let Some(end) = self.lower_return(value.clone(), span) {
                    return end;
                }
                self.end_loops(0);
                self.doubt_loops();
                Stmt::Return(value)
            }
            AssignStmt => self.lower_assign(env, s, span),
            ProcAssignStmt => self.lower_proc_assign(env, s, span),
            EventTriggerStmt => {
                let event = ast::first_expr(s);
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
            ExprStmt => match ast::first_expr(s).as_ref() {
                Some(x) => self.lower_expr_stmt(env, x, span),
                None => Stmt::Null,
            },
            IfStmt => {
                let cond = ast::first_expr(s);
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
                let cond = self.lower_at_once(|me| me.lower_expr(env, &cond, span));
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
                let Some(selector) = ast::first_expr(s) else {
                    return Stmt::Null;
                };
                if selector.kind() == TypeRefExpr
                    || self.is_nonintegral(env, &selector) && self.is_const(env, &selector)
                {
                    return self.lower_constant_case(env, s, &selector, span);
                }
                if ast::has_token(s, KwMatches) {
                    return self.lower_case_matches(env, s, span);
                }
                let labels = ast::children(s, CaseItem).flat_map(|i| ast::exprs(&i));
                let operands: Vec<SyntaxNode> =
                    [selector.clone()].into_iter().chain(labels).collect();
                let common = self.common_shape(env, &operands);
                let sel = self.lower_at_once(|me| me.lower_operand(env, &selector, span));
                let sel = settle(sel, common.width);
                // Conditions of the items when some label is a set of values.
                let mut ranges = Vec::new();
                let has_range = kind == CaseKind::Inside
                    && ast::children(s, CaseItem)
                        .flat_map(|i| ast::exprs(&i))
                        .any(|x| x.kind() == RangeExpr || self.unpacked_ty(env, &x).is_some());
                let mut items = Vec::new();
                let mut unmatched = Vec::new();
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
                        .collect::<Vec<_>>()
                        .iter()
                        .map(|x| {
                            let label = settle(self.lower_operand(env, x, span), common.width);
                            if let Some(why) = self.unmatched(x, kind, (&label, &sel), common) {
                                unmatched.push((self.lib.span(x), why));
                            }
                            label
                        })
                        .collect();
                    items.push(crate::ir::CaseItem { labels, body });
                }
                self.jumps.branches -= 1;
                self.unmatched_items(env, &selector, unmatched);
                let q = qualifier(s);
                if has_range {
                    let conds: Vec<&Expr> = ranges.iter().map(|r| &r.0).collect();
                    if default.is_none() && crate::cover::one_holds(&sel, &conds) {
                        default = ranges.pop().map(|(_, body)| Box::new(body));
                    }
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
                let attributes = self.attributes(env, &ast::attributes(s));
                let attr = |name: &str| {
                    let mut named = attributes.iter().filter(|a| a.name == name);
                    named.any(|a| truth(&a.value) == Some(true))
                };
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
                self.inlining.repeated += 1;
                let s = self.lower_loop(env, s, span);
                self.inlining.repeated -= 1;
                s
            }
            LabeledStmt => {
                // LRM 9.3.5: `disable` ends what the label is in front of.
                self.enter_jump(ast::name_of(s).or(Some(String::new())));
                let inner = s
                    .children()
                    .filter(|c| !matches!(c.kind(), Name | Attribute))
                    .last();
                let inner = inner.map_or(Stmt::Null, |b| self.lower_stmt(env, &b, span));
                match self.leave_jump() {
                    Some(stop) => Stmt::Block(vec![set_flag(&stop, false, span), inner]),
                    None => inner,
                }
            }
            TimingStmt | WaitStmt => {
                let waits = s.kind() == WaitStmt || ast::child(s, EventControl).is_some();
                let inner = match s
                    .children()
                    .filter(|c| {
                        !ast::is_expr(c.kind())
                            && !matches!(c.kind(), EventControl | DelayControl | Attribute)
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
        if let (true, Some(target)) = (is_nonblocking(x), ast::first_expr(x).as_ref()) {
            self.nonblocking_local(env, target, span);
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

    /// LRM 10.4.2, 6.21: automatic variables take no nonblocking assignments.
    fn nonblocking_local(&mut self, env: &Env, target: &SyntaxNode, span: Span) {
        if matches!(
            target.kind(),
            SyntaxKind::ConcatExpr | SyntaxKind::ParenExpr
        ) {
            for x in ast::exprs(target) {
                self.nonblocking_local(env, &x, span);
            }
            return;
        }
        for name in roots(target).iter().take(1) {
            if env.is_automatic(name) {
                let message = format!("nonblocking assignment to the automatic variable '{name}'");
                let span = self.span_or(target, span);
                self.diag(Code::AutomaticNonblocking, Some(span), message);
            }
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
    pub(crate) fn assignment_parts(
        &mut self,
        env: &Env,
        x: &SyntaxNode,
        span: Span,
    ) -> Option<(Vec<Expr>, Expr, bool)> {
        use SyntaxKind::*;
        let ex: Vec<SyntaxNode> = ast::exprs(x).collect();
        let (Some(l), Some(r)) = (ex.first(), ex.last()) else {
            return None;
        };
        if ex.len() < 2 {
            return None;
        }
        let op = ast::token_kinds(x).find(|k| is_assign_op(*k)).unwrap_or(Eq);
        let lhs = self.lower_lhs(env, l, span);
        let mut rhs = if matches!(op, Eq | Le) {
            self.lower_rhs(env, l, r, &lhs, span)
        } else {
            // LRM 11.4.10: the right side of a shift has its own width.
            let width = match binary_op(op) {
                Some(op) if keeps_right(op) => 0,
                _ => lhs.iter().map(|e| e.width).fold(0, u32::saturating_add),
            };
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
            let limit = lhs.iter().map(|e| e.width).fold(0, u32::saturating_add);
            self.lost_signs(env, x, &[&rhs], limit);
        }
        Some((lhs, rhs, op != Le))
    }

    pub(crate) fn lower_expr_stmt(&mut self, env: &mut Env, x: &SyntaxNode, span: Span) -> Stmt {
        match x.kind() {
            SyntaxKind::IncDecExpr => {
                if let Some(counted) = self.assign_counter(env, x, span) {
                    return counted;
                }
                let Some(t) = ast::first_expr(x) else {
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
            SyntaxKind::CastExpr => match ast::last_expr(x).as_ref() {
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
                        Some(ty)
                            if x.kind() == SyntaxKind::StreamingExpr
                                && p.direction == Direction::In =>
                        {
                            self.lower_to(env, x, ty, span)
                        }
                        // Only a pattern can also be the target of a port.
                        Some(ty)
                            if takes_type(x, ty)
                                && (p.direction == Direction::In
                                    || x.kind() != SyntaxKind::ConcatExpr) =>
                        {
                            self.lower_to(env, x, ty, span)
                        }
                        _ => self.lower_sized(env, x, span, width),
                    })
                }
                None => {
                    let child = &self.instances[first];
                    let given = child.default_of(&p.name).cloned();
                    let value = given.or_else(|| open_value(child, p));
                    value.map(|v| constant(v, span))
                }
                Some(Conn {
                    expr: None,
                    implicit: true,
                    ..
                }) => self.implicit_connection(env, &p.name, span),
                _ => {
                    let value = open_value(&self.instances[first], p);
                    value.map(|v| constant(v, span))
                }
            };
            let width = p.ty.as_ref().map_or(0, total_width);
            list.push((
                Connection {
                    port: self.intern(&p.name),
                    expr,
                    interface: None,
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

    /// The signal of this name that `.port` and `.*` connect (LRM 23.3.2.3).
    fn implicit_connection(&mut self, env: &Env, port: &str, span: Span) -> Option<Expr> {
        let (kind, ty) = match self.lookup(env, port)? {
            Sym::Signal { ty, id: Some(id) } => (ExprKind::Signal { signal: id, lsb: 0 }, ty),
            Sym::Const { value, ty } => (ExprKind::Const(flatten(&value)?), ty),
            _ => return None,
        };
        Some(Expr {
            kind,
            width: total_width(&ty),
            signed: ty.signed,
            span,
        })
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
                SyntaxKind::WildcardArg => {
                    let message = "'.*' is not followed, the ports of a black box are unknown";
                    self.diag(Code::Unfollowed, Some(span), message);
                    continue;
                }
                _ => i.to_string(),
            };
            let expr = match ast::first_expr(&a).as_ref() {
                Some(x) => Some(self.lower_expr(env, x, span)),
                None if a.kind() == SyntaxKind::NamedArg
                    && !ast::has_token(&a, SyntaxKind::LParen) =>
                {
                    let signal = self.implicit_connection(env, &port, span);
                    if signal.is_none() {
                        self.no_implicit_signal(&port, Some(span));
                    }
                    signal
                }
                None => None,
            };
            let port = self.intern(&port);
            out.push(Connection {
                port,
                expr,
                interface: None,
                span,
            });
        }
        for &id in ids {
            self.instances[id].connections = out.clone();
        }
    }
}
