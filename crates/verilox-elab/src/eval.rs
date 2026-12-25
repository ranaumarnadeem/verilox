// SPDX-License-Identifier: Apache-2.0
use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use verilox_const::{
    parse_decimal, parse_literal, Base as LitBase, Bit, LiteralError, LogicVec, MAX_WIDTH,
};
use verilox_diag::{Code, Diagnostic};
use verilox_hir::internal as ast;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::check::Res;
use crate::elab::{fit, to_f64, truth, values_match, Elab};
use crate::inline::{body_items, Actual, Formal};
use crate::ir::CaseKind;
use crate::lower::{case_kind, flatten, is_dollar, total_width, Picked};
use crate::scope::{Env, Frame, FrameId, ItemUse, Sym};
use crate::ty::{dim_size, types_match, Base, Member, Ty, Value};
use crate::unroll::{changed, effects, index_const, index_values, roots, Parts};

/// Loop iterations one constant function call may run (slang's default
/// step limit). A fuzzer reaches the limit often, so its build has a lower one.
const LOOP_BUDGET: u64 = if cfg!(fuzzing) { 1_000 } else { 100_000 };

/// Names a constant function call looked up outside its locals, with what
/// they resolved to from its declaring scope.
pub(crate) struct Reads {
    pub frames: Vec<FrameId>,
    pub names: HashMap<String, Option<Sym>>,
}

/// A finished constant function call: its declaring scope, its arguments,
/// the outside names it read, its value, the diagnostics its body reported
/// and whether it ran out of steps.
pub(crate) struct ConstCall {
    frames: Vec<FrameId>,
    args: Vec<Value>,
    reads: HashMap<String, Option<Sym>>,
    value: Option<Value>,
    diags: Vec<Diagnostic>,
    exhausted: bool,
}

fn hash_value(v: &Value, h: &mut impl Hasher) {
    std::mem::discriminant(v).hash(h);
    match v {
        Value::Logic(l) => l.hash(h),
        Value::Real(r) => r.to_bits().hash(h),
        Value::Str(s) => s.hash(h),
        Value::Array(a) => {
            a.len().hash(h);
            for x in a {
                hash_value(x, h);
            }
        }
    }
}

fn hash_args(args: &[Value]) -> u64 {
    let mut h = DefaultHasher::new();
    for a in args {
        hash_value(a, &mut h);
    }
    h.finish()
}

/// Equality that tells `0.0` from `-0.0` and matches a NaN to itself.
fn identical(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Real(x), Value::Real(y)) => x.to_bits() == y.to_bits(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| identical(p, q))
        }
        _ => a == b,
    }
}

/// Width and signedness of an expression before context sizing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shape {
    pub width: u32,
    pub signed: bool,
}

const BIT: Shape = Shape {
    width: 1,
    signed: false,
};

pub(crate) const INT: Shape = Shape {
    width: 32,
    signed: true,
};

fn bool_vec(b: Option<bool>) -> LogicVec {
    match b {
        Some(true) => LogicVec::from_u64(1, 1, false),
        Some(false) => LogicVec::from_u64(1, 0, false),
        None => LogicVec::xs(1),
    }
}

/// Converts an operand to `shape`, extending by the target signedness
/// (LRM 11.8.2).
pub(crate) fn to_shape(v: &LogicVec, shape: Shape) -> LogicVec {
    v.clone()
        .with_signed(shape.signed)
        .resize(shape.width.max(1))
        .with_signed(shape.signed)
}

/// Value of an integer literal and whether it was truncated to its size.
pub(crate) fn literal_value(text: &str) -> Option<(LogicVec, bool)> {
    let text = if text.contains(char::is_whitespace) {
        Cow::Owned(text.split_whitespace().collect())
    } else {
        Cow::Borrowed(text)
    };
    if let Some(rest) = text.strip_prefix('\'') {
        let fill = match rest {
            "0" => Some(Bit::Zero),
            "1" => Some(Bit::One),
            "x" | "X" => Some(Bit::X),
            "z" | "Z" | "?" => Some(Bit::Z),
            _ => None,
        };
        if let Some(bit) = fill {
            return Some((LogicVec::fill(1, bit), false));
        }
    }
    match text.find('\'') {
        Some(q) => {
            let size = if q == 0 {
                None
            } else {
                Some(text[..q].replace('_', "").parse::<u32>().ok()?)
            };
            let mut rest = &text[q + 1..];
            let signed = rest.starts_with(['s', 'S']);
            if signed {
                rest = &rest[1..];
            }
            let base = LitBase::from_char(rest.chars().next()?)?;
            let lit = parse_literal(size, signed, base, &rest[1..]).ok()?;
            Some((lit.value, lit.truncated))
        }
        None => parse_decimal(&text).ok().map(|l| (l.value, false)),
    }
}

/// Whether an integer literal's size, or the width an unsized one needs, is
/// over [`MAX_WIDTH`].
pub(crate) fn literal_too_wide(text: &str) -> bool {
    let text: String = text.split_whitespace().collect();
    let Some(q) = text.find('\'') else {
        return parse_decimal(&text) == Err(LiteralError::TooWide);
    };
    let size = text[..q].replace('_', "");
    if !size.is_empty() {
        return size.bytes().all(|b| b.is_ascii_digit())
            && size
                .parse::<u64>()
                .map_or(true, |s| s > u64::from(MAX_WIDTH));
    }
    let mut rest = &text[q + 1..];
    if rest.starts_with(['s', 'S']) {
        rest = &rest[1..];
    }
    match rest.chars().next().and_then(LitBase::from_char) {
        Some(base) => parse_literal(None, false, base, &rest[1..]) == Err(LiteralError::TooWide),
        None => false,
    }
}

/// A string as bits: 8 per character, the first character most significant
/// (LRM 5.9).
pub(crate) fn string_bits(s: &str) -> LogicVec {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return LogicVec::zeros(8);
    }
    let mut v = LogicVec::zeros((bytes.len() as u32).saturating_mul(8));
    for (i, b) in bytes.iter().rev().enumerate() {
        for k in 0..8u32 {
            if b >> k & 1 == 1 {
                v.set(i as u32 * 8 + k, Bit::One);
            }
        }
    }
    v
}

impl Elab<'_> {
    /// Self-determined shape of an integral expression (LRM 11.6.1).
    pub(crate) fn shape(&mut self, env: &Env, e: &SyntaxNode) -> Shape {
        use SyntaxKind::*;
        match crate::scope::item_use(env, e) {
            Some(ItemUse::Elem(a)) => {
                return Shape {
                    width: a.ty.width().max(1),
                    signed: a.ty.signed,
                }
            }
            Some(ItemUse::Index(_)) => return INT,
            None => {}
        }
        if let Some((x, at, ty)) = self.let_expansion(env, e) {
            return match ty {
                Some(t) => Shape {
                    width: t.width().max(1),
                    signed: t.signed,
                },
                None => self.shape(&at, &x),
            };
        }
        if matches!(e.kind(), CallExpr | MemberExpr) {
            if let Some(m) = self.method_call(env, e) {
                return m.shape();
            }
        }
        let sub = ast::exprs(e);
        match e.kind() {
            LiteralExpr => {
                if let Some(t) = ast::first_token(e).filter(|t| t.kind() == StringLiteral) {
                    let len = t.text().len().saturating_sub(2).max(1) as u32;
                    return Shape {
                        width: len.saturating_mul(8),
                        signed: false,
                    };
                }
                match literal_value(&ast::text(e)) {
                    Some((v, _)) => Shape {
                        width: v.width(),
                        signed: v.is_signed(),
                    },
                    None => INT,
                }
            }
            NameExpr | MemberExpr => match self.expr_ty(env, e) {
                Some(t) if t.is_integral() => Shape {
                    width: t.width(),
                    signed: t.signed,
                },
                _ => INT,
            },
            // A postfix `i++` has the value before it (LRM 11.4.2).
            ParenExpr | IncDecExpr => sub.first().map_or(BIT, |s| self.shape(env, s)),
            UnaryExpr => match ast::operator(e) {
                Some(Plus | Minus | Tilde) => sub.first().map_or(BIT, |s| self.shape(env, s)),
                _ => BIT,
            },
            BinaryExpr => {
                let a = sub.first().map_or(BIT, |s| self.shape(env, s));
                let b = sub.get(1).map_or(BIT, |s| self.shape(env, s));
                match ast::operator(e) {
                    Some(
                        EqEq | BangEq | EqEqEq | BangEqEq | EqEqQuestion | BangEqQuestion | Lt | Le
                        | Gt | Ge | AmpAmp | PipePipe | Arrow | DoubleArrow,
                    ) => BIT,
                    Some(Shl | Shr | AShl | AShr | StarStar) => a,
                    _ => Shape {
                        width: a.width.max(b.width),
                        signed: a.signed && b.signed,
                    },
                }
            }
            ConditionalExpr => match (sub.get(1), sub.get(2)) {
                (Some(b), Some(c)) => {
                    let (b, c) = (self.shape(env, b), self.shape(env, c));
                    Shape {
                        width: b.width.max(c.width),
                        signed: b.signed && c.signed,
                    }
                }
                _ => BIT,
            },
            InsideExpr => BIT,
            ConcatExpr => {
                let w = sub
                    .iter()
                    .fold(0u32, |w, s| w.saturating_add(self.shape(env, s).width));
                Shape {
                    width: if w > MAX_WIDTH { 1 } else { w.max(1) },
                    signed: false,
                }
            }
            ReplicationExpr => {
                let n = sub
                    .first()
                    .and_then(|c| self.eval_self(env, c).as_i64())
                    .unwrap_or(1)
                    .clamp(0, i64::from(u32::MAX)) as u32;
                let w = n.saturating_mul(sub.get(1).map_or(0, |c| self.shape(env, c).width));
                // LRM 11.4.12.1: a zero replication adds no bits to the
                // concatenation around it.
                Shape {
                    width: match w {
                        0 if n == 0 => 0,
                        w if w > MAX_WIDTH => 1,
                        w => w.max(1),
                    },
                    signed: false,
                }
            }
            SelectExpr => {
                let elem = |me: &mut Self| {
                    sub.first()
                        .and_then(|b| me.expr_ty(env, b))
                        .map_or(1, |t| select_elem(&t).width())
                };
                if ast::has_token(e, Colon) {
                    let l = sub.get(1).and_then(|x| self.eval_self(env, x).as_i64());
                    let r = sub.get(2).and_then(|x| self.eval_self(env, x).as_i64());
                    let el = elem(self);
                    let w = match (l, r) {
                        (Some(l), Some(r)) => dim_size((l, r)).saturating_mul(el),
                        _ => 1,
                    };
                    Shape {
                        width: if w > MAX_WIDTH { 1 } else { w },
                        signed: false,
                    }
                } else if ast::has_token(e, PlusColon) || ast::has_token(e, MinusColon) {
                    let el = elem(self);
                    let w = sub
                        .get(2)
                        .and_then(|x| self.eval_self(env, x).as_i64())
                        .unwrap_or(1)
                        .clamp(1, i64::from(u32::MAX)) as u32;
                    let w = w.saturating_mul(el);
                    Shape {
                        width: if w > MAX_WIDTH { 1 } else { w },
                        signed: false,
                    }
                } else {
                    match self.expr_ty(env, e) {
                        Some(t) if t.is_integral() => Shape {
                            width: t.width(),
                            signed: t.signed,
                        },
                        _ => BIT,
                    }
                }
            }
            CallExpr => match self.call_target(env, e) {
                Some((f, frames)) => {
                    let t = self.function_return_ty(&frames, &f);
                    Shape {
                        width: t.width().max(1),
                        signed: t.signed,
                    }
                }
                None => BIT,
            },
            SystemCallExpr => {
                let name = ast::first_token(e)
                    .map(|t| t.text().to_string())
                    .unwrap_or_default();
                match name.as_str() {
                    "$signed" | "$unsigned" => {
                        let w = self
                            .sys_args(e)
                            .first()
                            .map_or(1, |a| self.shape(env, a).width);
                        Shape {
                            width: w,
                            signed: name == "$signed",
                        }
                    }
                    "$onehot" | "$onehot0" | "$isunknown" => BIT,
                    _ => INT,
                }
            }
            CastExpr => match self.cast_target(env, e) {
                Some(CastTo::Ty(t)) => Shape {
                    width: t.width().max(1),
                    signed: t.signed,
                },
                Some(CastTo::Width(w)) => {
                    let s = sub.last().map_or(BIT, |x| self.shape(env, x));
                    Shape {
                        width: w,
                        signed: s.signed,
                    }
                }
                Some(CastTo::Sign(signed)) => {
                    let s = sub.last().map_or(BIT, |x| self.shape(env, x));
                    Shape {
                        width: s.width,
                        signed,
                    }
                }
                None => BIT,
            },
            _ => BIT,
        }
    }

    /// Evaluates an expression in its own (self-determined) context.
    pub(crate) fn eval_self(&mut self, env: &Env, e: &SyntaxNode) -> Value {
        if let Some(v) = self.eval_nonintegral(env, e) {
            return v;
        }
        let s = self.shape(env, e);
        Value::Logic(self.eval_at(env, e, s))
    }

    /// Evaluates an expression assigned to a value of type `ty`.
    pub(crate) fn eval_to(&mut self, env: &Env, e: &SyntaxNode, ty: &Ty) -> Value {
        if e.kind() == SyntaxKind::AssignPatternExpr {
            return self.eval_pattern(env, e, ty);
        }
        if e.kind() == SyntaxKind::TaggedExpr {
            return self.eval_tagged(env, e, ty);
        }
        if !ty.unpacked.is_empty() || ty.is_real() || ty.is_string() || !ty.is_integral() {
            return crate::elab::convert(self.eval_self(env, e), ty);
        }
        if let Some(v) = self.eval_nonintegral(env, e) {
            return crate::elab::convert(v, ty);
        }
        let s = self.shape(env, e);
        let target = Shape {
            width: s.width.max(ty.width()),
            signed: s.signed,
        };
        let v = self.eval_at(env, e, target);
        Value::Logic(fit(&v, ty))
    }

    fn eval_nonintegral(&mut self, env: &Env, e: &SyntaxNode) -> Option<Value> {
        if crate::scope::item_use(env, e).is_some() {
            return None;
        }
        if let Some((x, at, ty)) = self.let_expansion(env, e) {
            return match ty {
                Some(_) => None,
                None => self.eval_nonintegral(&at, &x),
            };
        }
        use SyntaxKind::*;
        match e.kind() {
            LiteralExpr => {
                let tok = ast::first_token(e)?;
                match tok.kind() {
                    StringLiteral => {
                        let t = tok.text();
                        let inner = t.strip_prefix('"').unwrap_or(t);
                        let inner = inner.strip_suffix('"').unwrap_or(inner);
                        Some(Value::Str(inner.to_string()))
                    }
                    RealLiteral => Some(Value::Real(tok.text().replace('_', "").parse().ok()?)),
                    _ => None,
                }
            }
            NameExpr => match self.lookup_expr(env, e) {
                Some(Sym::Const {
                    value: v @ (Value::Real(_) | Value::Str(_) | Value::Array(_)),
                    ..
                }) => Some(v),
                _ => None,
            },
            SelectExpr => match self.const_elem(env, e)? {
                v @ (Value::Real(_) | Value::Str(_) | Value::Array(_)) => Some(v),
                Value::Logic(_) => None,
            },
            ParenExpr => {
                let inner = ast::exprs(e).into_iter().next()?;
                self.eval_nonintegral(env, &inner)
            }
            UnaryExpr => {
                let inner = ast::exprs(e).into_iter().next()?;
                match (ast::operator(e)?, self.eval_nonintegral(env, &inner)?) {
                    (Minus, Value::Real(r)) => Some(Value::Real(-r)),
                    (Plus, Value::Real(r)) => Some(Value::Real(r)),
                    _ => None,
                }
            }
            SystemCallExpr => {
                let name = ast::first_token(e)?.text().to_string();
                if name != "$itor" {
                    return None;
                }
                let arg = self.sys_args(e).into_iter().next()?;
                let v = self.eval_self(env, &arg);
                Some(Value::Real(real_of(v)?))
            }
            BinaryExpr => {
                let sub = ast::exprs(e);
                let (a, b) = (sub.first()?, sub.get(1)?);
                let (va, vb) = (self.eval_nonintegral(env, a), self.eval_nonintegral(env, b));
                if !matches!(va, Some(Value::Real(_))) && !matches!(vb, Some(Value::Real(_))) {
                    return None;
                }
                let x = real_of(match va {
                    Some(v) => v,
                    None => self.eval_self(env, a),
                })?;
                let y = real_of(match vb {
                    Some(v) => v,
                    None => self.eval_self(env, b),
                })?;
                let r = match ast::operator(e)? {
                    Plus => x + y,
                    Minus => x - y,
                    Star => x * y,
                    Slash => x / y,
                    StarStar => x.powf(y),
                    _ => return None,
                };
                Some(Value::Real(r))
            }
            ConditionalExpr => {
                let sub = ast::exprs(e);
                let (c, a, b) = (sub.first()?, sub.get(1)?, sub.get(2)?);
                let (va, vb) = (self.eval_nonintegral(env, a), self.eval_nonintegral(env, b));
                if va.is_none() && vb.is_none() {
                    return None;
                }
                let cv = self.eval_self(env, c);
                match truth(&cv) {
                    Some(true) => Some(match va {
                        Some(v) => v,
                        None => self.eval_self(env, a),
                    }),
                    _ => Some(match vb {
                        Some(v) => v,
                        None => self.eval_self(env, b),
                    }),
                }
            }
            _ => None,
        }
    }

    /// Evaluates an integral expression at `shape`: the context width and
    /// the expression's signedness.
    pub(crate) fn eval_at(&mut self, env: &Env, e: &SyntaxNode, shape: Shape) -> LogicVec {
        match crate::scope::item_use(env, e) {
            Some(ItemUse::Elem(a)) => {
                return match a.value {
                    Some(v) => to_shape(&v, shape),
                    None => LogicVec::xs(shape.width.max(1)),
                }
            }
            Some(ItemUse::Index(k)) => return to_shape(&LogicVec::from_i64(32, k, true), shape),
            None => {}
        }
        if let Some((x, at, ty)) = self.let_expansion(env, e) {
            return match ty {
                Some(t) => match self.eval_to(&at, &x, &t) {
                    Value::Logic(v) => v.with_signed(t.signed).resize(shape.width),
                    _ => LogicVec::xs(shape.width.max(1)),
                },
                None => self.eval_at(&at, &x, shape),
            };
        }
        use SyntaxKind::*;
        let sub = ast::exprs(e);
        let x = || LogicVec::xs(shape.width.max(1));
        if matches!(e.kind(), CallExpr | MemberExpr) {
            if let Some(m) = self.method_call(env, e) {
                return match self.method_value(env, &m) {
                    Some(v) => to_shape(&v, shape),
                    None => x(),
                };
            }
        }
        match e.kind() {
            LiteralExpr => {
                let tok = ast::first_token(e);
                if let Some(t) = tok.as_ref().filter(|t| t.kind() == StringLiteral) {
                    let t = t.text();
                    let inner = t.get(1..t.len().saturating_sub(1)).unwrap_or("");
                    return to_shape(&string_bits(inner), shape);
                }
                match literal_value(&ast::text(e)) {
                    Some((v, _)) if tok.is_some_and(|t| t.kind() == UnbasedUnsized) => {
                        LogicVec::fill(shape.width.max(1), v.get(0))
                    }
                    Some((v, _)) => to_shape(&v, shape),
                    None => x(),
                }
            }
            NameExpr | MemberExpr => match self.lookup_expr(env, e) {
                Some(Sym::Const {
                    value: Value::Logic(v),
                    ..
                }) => to_shape(&v, shape),
                Some(Sym::Const {
                    value: Value::Real(r),
                    ..
                }) => LogicVec::from_i64(shape.width.max(1), r.round() as i64, shape.signed),
                Some(Sym::Const {
                    value: Value::Str(s),
                    ..
                }) => to_shape(&string_bits(&s), shape),
                _ => {
                    if e.kind() == MemberExpr {
                        if let Some(v) = self.member_value(env, e) {
                            return to_shape(&v, shape);
                        }
                    }
                    x()
                }
            },
            IncDecExpr if is_prefix(e) => match sub.first() {
                Some(s) => {
                    let own = self.shape(env, s);
                    let v = self.eval_at(env, s, own);
                    to_shape(&stepped(&v, e), shape)
                }
                None => x(),
            },
            ParenExpr | IncDecExpr => match sub.first() {
                Some(s) => self.eval_at(env, s, shape),
                None => x(),
            },
            UnaryExpr => {
                let Some(a) = sub.first() else { return x() };
                match ast::operator(e) {
                    Some(Plus) => self.eval_at(env, a, shape),
                    Some(Minus) => self.eval_at(env, a, shape).neg(),
                    Some(Tilde) => self.eval_at(env, a, shape).not(),
                    Some(op) => {
                        let s = self.shape(env, a);
                        let v = self.eval_at(env, a, s);
                        let r = match op {
                            Bang => v.logical_not(),
                            Amp => v.reduce_and(),
                            TildeAmp => v.reduce_nand(),
                            Pipe => v.reduce_or(),
                            TildePipe => v.reduce_nor(),
                            Caret => v.reduce_xor(),
                            TildeCaret | CaretTilde => v.reduce_xnor(),
                            _ => LogicVec::xs(1),
                        };
                        to_shape(&r, shape)
                    }
                    None => x(),
                }
            }
            BinaryExpr => match self.type_compare(env, e) {
                Some(same) => to_shape(&LogicVec::from_u64(1, u64::from(same), false), shape),
                None => self.eval_binary(env, e, &sub, shape),
            },
            ConditionalExpr => {
                let (Some(c), Some(a), Some(b)) = (sub.first(), sub.get(1), sub.get(2)) else {
                    return x();
                };
                let cs = self.shape(env, c);
                let cond = self.eval_at(env, c, cs);
                match cond.to_bool() {
                    Some(true) => self.eval_at(env, a, shape),
                    Some(false) => self.eval_at(env, b, shape),
                    None => {
                        let va = self.eval_at(env, a, shape);
                        let vb = self.eval_at(env, b, shape);
                        to_shape(&LogicVec::conditional(&cond, &va, &vb), shape)
                    }
                }
            }
            ConcatExpr => {
                let parts: Vec<LogicVec> = sub
                    .iter()
                    .filter_map(|s| {
                        let sh = self.shape(env, s);
                        (sh.width > 0).then(|| self.eval_at(env, s, sh))
                    })
                    .collect();
                match LogicVec::concat(&parts) {
                    Some(v) => to_shape(&v, shape),
                    None => x(),
                }
            }
            ReplicationExpr => {
                let (Some(n), Some(inner)) = (sub.first(), sub.get(1)) else {
                    return x();
                };
                let count = self.eval_self(env, n).as_i64().unwrap_or(0);
                let s = self.shape(env, inner);
                let v = self.eval_at(env, inner, s);
                match u32::try_from(count).ok().and_then(|c| v.replicate(c)) {
                    Some(r) => to_shape(&r, shape),
                    None => x(),
                }
            }
            SelectExpr if self.const_elem(env, e).is_some() => match self.const_elem(env, e) {
                Some(Value::Logic(v)) => to_shape(&v, shape),
                _ => x(),
            },
            SelectExpr => match self.eval_select(env, e, &sub) {
                Some(v) => to_shape(&v, shape),
                None => x(),
            },
            CallExpr => match self.call_function(env, e) {
                Some(Value::Logic(v)) => to_shape(&v, shape),
                Some(Value::Real(r)) => {
                    LogicVec::from_i64(shape.width.max(1), r.round() as i64, shape.signed)
                }
                _ => x(),
            },
            SystemCallExpr => match self.system_call(env, e) {
                Some(v) => to_shape(&v, shape),
                None => x(),
            },
            CastExpr => match self.cast_target(env, e) {
                Some(CastTo::Ty(t)) => match sub.last().map(|s| self.eval_to(env, s, &t)) {
                    Some(Value::Logic(v)) => to_shape(&v, shape),
                    _ => x(),
                },
                Some(CastTo::Width(w)) => {
                    let Some(inner) = sub.last() else { return x() };
                    let s = self.shape(env, inner);
                    let v = self.eval_at(
                        env,
                        inner,
                        Shape {
                            width: s.width.max(w),
                            signed: s.signed,
                        },
                    );
                    let cut = to_shape(
                        &v,
                        Shape {
                            width: w,
                            signed: s.signed,
                        },
                    );
                    to_shape(&cut, shape)
                }
                Some(CastTo::Sign(signed)) => {
                    let Some(inner) = sub.last() else { return x() };
                    let s = self.shape(env, inner);
                    let v = self.eval_at(env, inner, s).with_signed(signed);
                    to_shape(&v, shape)
                }
                None => x(),
            },
            InsideExpr => {
                let Some((a, set)) = sub.split_first() else {
                    return x();
                };
                if self.eval_nonintegral(env, a).is_some() {
                    return x();
                }
                let common = self.common_shape(env, &sub);
                let va = self.eval_at(env, a, common);
                let mut result = Some(false);
                for item in set {
                    let hit = self.is_member(env, &va, item, common);
                    result = or3(result, hit);
                }
                to_shape(&bool_vec(result), shape)
            }
            _ => x(),
        }
    }

    /// The width and signedness at which a value is compared with the items of
    /// a set or a `case`: the widest, signed when all are (LRM 11.4.13, 12.5).
    pub(crate) fn common_shape(&mut self, env: &Env, operands: &[SyntaxNode]) -> Shape {
        let mut common: Option<Shape> = None;
        for x in operands {
            let parts = match x.kind() {
                SyntaxKind::RangeExpr => ast::exprs(x),
                _ => vec![x.clone()],
            };
            for p in parts.iter().filter(|p| !is_dollar(p)) {
                let s = self.shape(env, p);
                common = Some(common.map_or(s, |c| Shape {
                    width: c.width.max(s.width),
                    signed: c.signed && s.signed,
                }));
            }
        }
        common.unwrap_or(BIT)
    }

    /// Whether `value` matches an item of a set: a value, where x and z match
    /// anything, or a range.
    fn is_member(
        &mut self,
        env: &Env,
        value: &LogicVec,
        item: &SyntaxNode,
        common: Shape,
    ) -> Option<bool> {
        if item.kind() != SyntaxKind::RangeExpr {
            let v = self.eval_at(env, item, common);
            return value.wildcard_eq(&v).to_bool();
        }
        let bounds = ast::exprs(item);
        let mut side = |bound: Option<&SyntaxNode>, low: bool| {
            let bound = bound?;
            if is_dollar(bound) {
                return Some(true);
            }
            let v = self.eval_at(env, bound, common);
            let holds = if low { value.ge(&v) } else { value.le(&v) };
            holds.to_bool()
        };
        let low = side(bounds.first(), true);
        and3(low, side(bounds.get(1), false))
    }

    /// Whether the value of a `case` matches a label (LRM 12.5.1, 12.5.4).
    fn label_matches(
        &mut self,
        env: &Env,
        value: &LogicVec,
        label: &SyntaxNode,
        kind: CaseKind,
        common: Shape,
    ) -> bool {
        if kind == CaseKind::Inside {
            return self.is_member(env, value, label, common) == Some(true);
        }
        let label = self.eval_at(env, label, common);
        let any = |b: Bit| match kind {
            CaseKind::Casez => b == Bit::Z,
            CaseKind::Casex => matches!(b, Bit::X | Bit::Z),
            _ => false,
        };
        (0..common.width).all(|i| {
            let (a, b) = (value.get(i), label.get(i));
            a == b || any(a) || any(b)
        })
    }

    fn eval_binary(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        sub: &[SyntaxNode],
        shape: Shape,
    ) -> LogicVec {
        use SyntaxKind::*;
        let (Some(a), Some(b), Some(op)) = (sub.first(), sub.get(1), ast::operator(e)) else {
            return LogicVec::xs(shape.width.max(1));
        };
        match op {
            EqEq | BangEq | EqEqEq | BangEqEq | EqEqQuestion | BangEqQuestion | Lt | Le | Gt
            | Ge => {
                let (sa, sb) = (self.shape(env, a), self.shape(env, b));
                let inner = Shape {
                    width: sa.width.max(sb.width),
                    signed: sa.signed && sb.signed,
                };
                let (va, vb) = (self.eval_at(env, a, inner), self.eval_at(env, b, inner));
                let r = match op {
                    EqEq => va.logic_eq(&vb),
                    BangEq => va.logic_ne(&vb),
                    EqEqEq => va.case_eq(&vb),
                    BangEqEq => va.case_ne(&vb),
                    EqEqQuestion => va.wildcard_eq(&vb),
                    BangEqQuestion => va.wildcard_ne(&vb),
                    Lt => va.lt(&vb),
                    Le => va.le(&vb),
                    Gt => va.gt(&vb),
                    _ => va.ge(&vb),
                };
                to_shape(&r, shape)
            }
            AmpAmp | PipePipe | Arrow | DoubleArrow => {
                let (sa, sb) = (self.shape(env, a), self.shape(env, b));
                let (va, vb) = (self.eval_at(env, a, sa), self.eval_at(env, b, sb));
                let r = match op {
                    AmpAmp => va.logical_and(&vb),
                    PipePipe => va.logical_or(&vb),
                    Arrow => va.logical_not().logical_or(&vb),
                    _ => bool_vec(match (va.to_bool(), vb.to_bool()) {
                        (Some(x), Some(y)) => Some(x == y),
                        _ => None,
                    }),
                };
                to_shape(&r, shape)
            }
            Shl | Shr | AShl | AShr | StarStar => {
                let va = self.eval_at(env, a, shape);
                let sb = self.shape(env, b);
                let vb = self.eval_at(env, b, sb);
                match op {
                    Shl => va.shl(&vb),
                    Shr => va.shr(&vb),
                    AShl => va.ashl(&vb),
                    AShr => va.ashr(&vb),
                    _ => va.pow(&vb),
                }
            }
            _ => {
                let (va, vb) = (self.eval_at(env, a, shape), self.eval_at(env, b, shape));
                match op {
                    Plus => va.add(&vb),
                    Minus => va.sub(&vb),
                    Star => va.mul(&vb),
                    Slash => va.div(&vb),
                    Percent => va.rem(&vb),
                    Amp => va.and(&vb),
                    Pipe => va.or(&vb),
                    Caret => va.xor(&vb),
                    TildeCaret | CaretTilde => va.xnor(&vb),
                    _ => LogicVec::xs(shape.width.max(1)),
                }
            }
        }
    }

    fn eval_select(&mut self, env: &Env, e: &SyntaxNode, sub: &[SyntaxNode]) -> Option<LogicVec> {
        use SyntaxKind::*;
        let base = sub.first()?;
        let ty = self.expr_ty(env, base);
        if ty.as_ref().is_some_and(|t| !t.unpacked.is_empty()) {
            return self.element_bits(env, e);
        }
        let bs = self.shape(env, base);
        let bv = self.eval_at(env, base, bs);
        let (msb, lsb) = ty
            .as_ref()
            .map_or((i64::from(bv.width()) - 1, 0), |t| t.msb_lsb());
        let elem = i64::from(ty.as_ref().map_or(1, |t| select_elem(t).width()));
        let offset = |i: i64| {
            if msb >= lsb {
                i.checked_sub(lsb)
            } else {
                lsb.checked_sub(i)
            }
        };
        let width = |n: i64| {
            u32::try_from(n.checked_mul(elem)?)
                .ok()
                .filter(|w| *w <= MAX_WIDTH)
        };
        if ast::has_token(e, Colon) {
            let l = self.eval_self(env, sub.get(1)?).as_i64()?;
            let r = self.eval_self(env, sub.get(2)?).as_i64()?;
            let w = width(i64::from(dim_size((l, r))))?;
            let lo = offset(l)
                .zip(offset(r))
                .and_then(|(a, b)| a.min(b).checked_mul(elem));
            return Some(bv.part_select(lo, w));
        }
        if ast::has_token(e, PlusColon) || ast::has_token(e, MinusColon) {
            let start = self.eval_self(env, sub.get(1)?).as_i64();
            let w = self.eval_self(env, sub.get(2)?).as_i64()?;
            let up = ast::has_token(e, PlusColon);
            let lo = start.and_then(|s| {
                let (first, last) = if up {
                    (s, s.checked_add(w)?.checked_sub(1)?)
                } else {
                    (s.checked_sub(w)?.checked_add(1)?, s)
                };
                offset(first)?.min(offset(last)?).checked_mul(elem)
            });
            return Some(bv.part_select(lo, width(w)?));
        }
        let i = self
            .eval_self(env, sub.get(1)?)
            .as_i64()
            .and_then(|i| offset(i)?.checked_mul(elem));
        Some(bv.part_select(i, u32::try_from(elem).ok()?))
    }

    /// Element of a constant unpacked array selected by one index.
    fn const_elem(&mut self, env: &Env, e: &SyntaxNode) -> Option<Value> {
        use SyntaxKind::*;
        if ast::has_token(e, Colon) || ast::has_token(e, PlusColon) || ast::has_token(e, MinusColon)
        {
            return None;
        }
        let sub = ast::exprs(e);
        let base = sub.first()?;
        let (items, ty) = match base.kind() {
            NameExpr => match self.lookup_expr(env, base)? {
                Sym::Const {
                    value: Value::Array(v),
                    ty,
                } => (v, Ty::clone(&ty)),
                _ => return None,
            },
            SelectExpr => {
                let Value::Array(v) = self.const_elem(env, base)? else {
                    return None;
                };
                (v, self.expr_ty(env, base)?)
            }
            _ => return None,
        };
        let (l, r) = *ty.unpacked.first()?;
        let i = self.eval_self(env, sub.get(1)?).as_i64()?;
        let off = if l <= r { i - l } else { l - i };
        items.get(usize::try_from(off).ok()?).cloned()
    }

    /// The items of an assignment pattern, with a replication `'{n{...}}`
    /// expanded into positional items.
    pub(crate) fn pattern_items(&mut self, env: &Env, e: &SyntaxNode) -> PatternItems {
        use SyntaxKind::*;
        let mut items = PatternItems::default();
        let direct: Vec<SyntaxNode> = e.children().collect();
        let replication = direct.len() == 2
            && ast::is_expr(direct[0].kind())
            && direct[1].kind() == ConcatExpr
            && !ast::has_token(e, Comma);
        if replication {
            let n = self
                .eval_self(env, &direct[0])
                .as_i64()
                .unwrap_or(0)
                .clamp(0, 1 << 16) as usize;
            let inner = ast::exprs(&direct[1]);
            for _ in 0..n {
                items.positional.extend(inner.iter().cloned());
            }
            return items;
        }
        for c in direct {
            match c.kind() {
                PatternItem => {
                    let ex = ast::exprs(&c);
                    if ast::has_token(&c, KwDefault) {
                        items.default = ex.last().cloned();
                    } else if let (Some(k), Some(v)) = (ex.first(), ex.get(1)) {
                        items.keyed.push((k.clone(), v.clone()));
                    }
                }
                k if ast::is_expr(k) => items.positional.push(c),
                _ => {}
            }
        }
        items
    }

    /// Value of an assignment pattern `'{...}` assigned to type `ty`
    /// (LRM 10.9): positional items, `key: value` items keyed by member
    /// name or index, a `default:` item, or a replication `'{n{...}}`.
    pub(crate) fn eval_pattern(&mut self, env: &Env, e: &SyntaxNode, ty: &Ty) -> Value {
        use SyntaxKind::*;
        let PatternItems {
            positional,
            keyed,
            default,
        } = self.pattern_items(env, e);
        if !ty.unpacked.is_empty() {
            let elem = select_elem(ty);
            let (l, r) = ty.unpacked[0];
            let n = (dim_size((l, r)) as usize).min(1 << 16);
            let mut slots: Vec<Option<Value>> = vec![None; n];
            for (k, x) in positional.iter().enumerate().take(n) {
                slots[k] = Some(self.eval_to(env, x, &elem));
            }
            for (k, x) in &keyed {
                let Some(i) = self.eval_self(env, k).as_i64() else {
                    continue;
                };
                let off = if l <= r { i - l } else { l - i };
                let v = self.eval_to(env, x, &elem);
                if let Some(slot) = usize::try_from(off).ok().and_then(|o| slots.get_mut(o)) {
                    *slot = Some(v);
                }
            }
            let fill = match &default {
                Some(d) => self.eval_default(env, d, &elem),
                None => {
                    crate::elab::convert(Value::Logic(LogicVec::xs(elem.width().max(1))), &elem)
                }
            };
            return Value::Array(
                slots
                    .into_iter()
                    .map(|s| s.unwrap_or_else(|| fill.clone()))
                    .collect(),
            );
        }
        let width = ty.width().max(1);
        let mut out = LogicVec::xs(width);
        if ty.packed.is_empty() && !ty.members.is_empty() {
            for (k, m) in ty.members.iter().enumerate() {
                let by_name = keyed.iter().find(|(key, _)| {
                    key.kind() == NameExpr && ast::path_segments(key).as_slice() == [m.name.clone()]
                });
                let value = match by_name
                    .map(|(_, v)| v.clone())
                    .or_else(|| positional.get(k).cloned())
                {
                    Some(src) => self.eval_to(env, &src, &m.ty),
                    None => match &default {
                        Some(d) => self.eval_default(env, d, &m.ty),
                        None => continue,
                    },
                };
                if let Some(bits) = flatten(&value) {
                    put_bits(&mut out, m.offset, &bits);
                }
            }
        } else {
            let elem = if ty.packed.is_empty() {
                Ty::logic(1, false)
            } else {
                select_elem(ty)
            };
            let ew = elem.width().max(1);
            let n = width / ew;
            let (msb, lsb) = ty.msb_lsb();
            let mut keys = Vec::new();
            for (k, x) in &keyed {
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
                    .or_else(|| positional.get(k as usize).cloned());
                let value = match (src, &default) {
                    (Some(src), _) => self.eval_to(env, &src, &elem),
                    (None, Some(d)) => self.eval_default(env, d, &elem),
                    (None, None) => continue,
                };
                if let Value::Logic(bits) = value {
                    put_bits(&mut out, (n - 1 - k) * ew, &bits);
                }
            }
        }
        Value::Logic(fit(&out, ty))
    }

    /// LRM 10.9.1, 10.9.2: a `default:` value applies to each element of an
    /// unpacked array and each member of a structure, down to a type it
    /// matches or one that is neither, as slang reads it.
    pub(crate) fn eval_default(&mut self, env: &Env, d: &SyntaxNode, ty: &Ty) -> Value {
        if !is_aggregate(ty) || self.expr_ty(env, d).is_some_and(|t| same_type(&t, ty)) {
            return self.eval_to(env, d, ty);
        }
        let elem = select_elem(ty);
        if let Some(&dim) = ty.unpacked.first() {
            let one = self.eval_default(env, d, &elem);
            let n = (dim_size(dim) as usize).min(1 << 16);
            return Value::Array(vec![one; n]);
        }
        let mut out = LogicVec::xs(ty.width().max(1));
        if let Some(&dim) = ty.packed.first() {
            if let Some(bits) = flatten(&self.eval_default(env, d, &elem)) {
                for k in 0..dim_size(dim) {
                    put_bits(&mut out, k.saturating_mul(bits.width()), &bits);
                }
            }
        } else {
            for m in ty.members.iter() {
                if let Some(bits) = flatten(&self.eval_default(env, d, &m.ty)) {
                    put_bits(&mut out, m.offset, &bits);
                }
            }
        }
        Value::Logic(fit(&out, ty))
    }

    /// The bits of a member of a struct, or of an element of one that is an
    /// array.
    fn element_bits(&mut self, env: &Env, e: &SyntaxNode) -> Option<LogicVec> {
        match e.kind() {
            SyntaxKind::MemberExpr => self.member_value(env, e),
            SyntaxKind::SelectExpr => {
                let sub = ast::exprs(e);
                let ty = self.expr_ty(env, sub.first()?)?;
                let all = self.element_bits(env, sub.first()?)?;
                match self.pick(env, e, &sub, &ty)? {
                    Picked::Fixed { lsb, width, .. } => {
                        Some(all.part_select(Some(i64::from(lsb)), width))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn member_value(&mut self, env: &Env, e: &SyntaxNode) -> Option<LogicVec> {
        let base = ast::exprs(e).into_iter().next()?;
        let ty = self.expr_ty(env, &base)?;
        let name = ast::name_of(e)?;
        let m = ty.members.iter().find(|m| m.name == name)?.clone();
        let bs = self.shape(env, &base);
        let v = self.eval_at(env, &base, bs);
        Some(v.part_select(Some(i64::from(m.offset)), total_width(&m.ty)))
    }

    /// Looks up the name of a called function or task. In its own body the
    /// name of a function is also the variable with its result.
    pub(crate) fn lookup_subroutine(&mut self, env: &Env, name: &SyntaxNode) -> Option<Sym> {
        let outside = Env {
            frames: env.frames.clone(),
            ..Env::default()
        };
        self.lookup_expr(&outside, name)
    }

    /// Looks up a `NameExpr`, plain or package-scoped.
    pub(crate) fn lookup_expr(&mut self, env: &Env, e: &SyntaxNode) -> Option<Sym> {
        if e.kind() != SyntaxKind::NameExpr {
            return None;
        }
        let segs = ast::path_segments(e);
        match segs.as_slice() {
            [name] => self.lookup(env, name),
            [pkg, name] => self.package_sym(pkg, name),
            _ => None,
        }
    }

    /// Type of an expression that names a declared object, member or
    /// element.
    pub(crate) fn expr_ty(&mut self, env: &Env, e: &SyntaxNode) -> Option<Ty> {
        match crate::scope::item_use(env, e) {
            Some(ItemUse::Elem(a)) => return Some(a.ty),
            Some(ItemUse::Index(_)) => return Some(Ty::int()),
            None => {}
        }
        if let Some((x, at, ty)) = self.let_expansion(env, e) {
            return ty.or_else(|| self.expr_ty(&at, &x));
        }
        if matches!(e.kind(), SyntaxKind::CallExpr | SyntaxKind::MemberExpr) {
            if let Some(m) = self.method_call(env, e) {
                return Some(m.ty());
            }
        }
        match e.kind() {
            SyntaxKind::NameExpr => match self.lookup_expr(env, e) {
                Some(Sym::Const { ty, .. }) => Some(Ty::clone(&ty)),
                Some(Sym::Signal { ty, .. }) => Some(ty),
                Some(_) => None,
                None => match self.resolve(env, e) {
                    Some(Res::Signal { ty, .. }) => Some(ty),
                    _ => None,
                },
            },
            SyntaxKind::MemberExpr => {
                let base = ast::exprs(e).into_iter().next()?;
                let name = ast::name_of(e)?;
                if let Some(t) = self.expr_ty(env, &base) {
                    return t
                        .members
                        .iter()
                        .find(|m| m.name == name)
                        .map(|m| m.ty.clone());
                }
                match self.resolve(env, e) {
                    Some(Res::Signal { ty, .. }) => Some(ty),
                    _ => None,
                }
            }
            SyntaxKind::SelectExpr => {
                let base = ast::exprs(e).into_iter().next()?;
                let t = self.expr_ty(env, &base)?;
                let part = ast::has_token(e, SyntaxKind::Colon)
                    || ast::has_token(e, SyntaxKind::PlusColon)
                    || ast::has_token(e, SyntaxKind::MinusColon);
                if !part {
                    return Some(select_elem(&t));
                }
                let n = self.shape_of_slice(env, e)?;
                if t.unpacked.is_empty() {
                    let width = select_elem(&t).width().saturating_mul(n);
                    return Some(Ty::logic(width, false));
                }
                let mut s = t;
                s.name = None;
                if let Some(first) = s.unpacked.first_mut() {
                    *first = (0, i64::from(n) - 1);
                }
                Some(s)
            }
            SyntaxKind::ParenExpr => {
                let inner = ast::exprs(e).into_iter().next()?;
                self.expr_ty(env, &inner)
            }
            SyntaxKind::CallExpr => {
                let (f, frames) = self.call_target(env, e)?;
                Some(self.function_return_ty(&frames, &f))
            }
            SyntaxKind::ConcatExpr | SyntaxKind::ReplicationExpr => {
                Some(Ty::logic(self.shape(env, e).width, false))
            }
            SyntaxKind::CastExpr => match self.cast_target(env, e)? {
                CastTo::Ty(t) => Some(t),
                _ => None,
            },
            _ => None,
        }
    }

    /// Element count of a range select of an unpacked array.
    fn shape_of_slice(&mut self, env: &Env, e: &SyntaxNode) -> Option<u32> {
        let sub = ast::exprs(e);
        if ast::has_token(e, SyntaxKind::Colon) {
            let l = self.eval_self(env, sub.get(1)?).as_i64()?;
            let r = self.eval_self(env, sub.get(2)?).as_i64()?;
            return Some(dim_size((l, r)));
        }
        u32::try_from(self.eval_self(env, sub.get(2)?).as_i64()?).ok()
    }

    pub(crate) fn sys_args(&self, e: &SyntaxNode) -> Vec<SyntaxNode> {
        ast::child(e, SyntaxKind::ArgList)
            .map(|l| {
                l.children()
                    .filter_map(|a| {
                        a.children()
                            .find(|c| ast::is_expr(c.kind()) || c.kind() == SyntaxKind::DataType)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn arg_ty(&mut self, env: &Env, a: &SyntaxNode) -> Option<Ty> {
        match a.kind() {
            SyntaxKind::DataType => Some(self.resolve_type(env, a)),
            SyntaxKind::NameExpr => match self.lookup_expr(env, a) {
                Some(Sym::Type(t)) => Some(t),
                Some(Sym::Const { ty, .. }) => Some(Ty::clone(&ty)),
                Some(Sym::Signal { ty, .. }) => Some(ty),
                _ => self.expr_ty(env, a),
            },
            _ => self.expr_ty(env, a).or_else(|| {
                let s = self.shape(env, a);
                Some(Ty::logic(s.width, s.signed))
            }),
        }
    }

    fn system_call(&mut self, env: &Env, e: &SyntaxNode) -> Option<LogicVec> {
        let name = ast::first_token(e)?.text().to_string();
        let args = self.sys_args(e);
        let int = |v: i64| LogicVec::from_i64(32, v, true);
        match name.as_str() {
            "$clog2" => {
                let Value::Logic(v) = self.eval_self(env, args.first()?) else {
                    return None;
                };
                if !v.is_known() {
                    return Some(LogicVec::xs(32));
                }
                let u = v.with_signed(false).to_biguint()?;
                let one = num_bigint::BigUint::from(1u32);
                if u <= one {
                    return Some(int(0));
                }
                Some(int(i64::try_from((u - one).bits()).unwrap_or(i64::MAX)))
            }
            "$bits" => {
                let t = self.arg_ty(env, args.first()?)?;
                let total = t
                    .unpacked_sizes()
                    .iter()
                    .fold(u64::from(t.width()), |w, &n| w.saturating_mul(u64::from(n)));
                Some(int(i64::try_from(total).unwrap_or(i64::MAX)))
            }
            "$signed" | "$unsigned" => {
                let a = args.first()?;
                let s = self.shape(env, a);
                Some(self.eval_at(env, a, s).with_signed(name == "$signed"))
            }
            "$rtoi" => match self.eval_self(env, args.first()?) {
                Value::Real(r) => Some(int(r.trunc() as i64)),
                Value::Logic(v) => Some(to_shape(&v, INT)),
                Value::Str(_) | Value::Array(_) => None,
            },
            "$size" | "$high" | "$low" | "$left" | "$right" | "$increment" => {
                let t = self.arg_ty(env, args.first()?)?;
                let dim = match args.get(1) {
                    Some(d) => usize::try_from(self.eval_self(env, d).as_i64()?.max(1) - 1).ok()?,
                    None => 0,
                };
                let dims: Vec<(i64, i64)> =
                    t.unpacked.iter().chain(t.packed.iter()).copied().collect();
                let (l, r) = match dims.get(dim) {
                    Some(d) => *d,
                    None if dim == 0 => (i64::from(t.width()) - 1, 0),
                    None => return Some(LogicVec::xs(32)),
                };
                Some(int(match name.as_str() {
                    "$size" => i64::from(dim_size((l, r))),
                    "$high" => l.max(r),
                    "$low" => l.min(r),
                    "$left" => l,
                    "$right" => r,
                    _ => {
                        if l >= r {
                            1
                        } else {
                            -1
                        }
                    }
                }))
            }
            "$countones" | "$onehot" | "$onehot0" | "$isunknown" => {
                let Value::Logic(v) = self.eval_self(env, args.first()?) else {
                    return None;
                };
                let ones = (0..v.width()).filter(|&i| v.get(i) == Bit::One).count();
                let unknown = !v.is_known();
                Some(match name.as_str() {
                    "$countones" => int(ones as i64),
                    "$onehot" => bool_vec(Some(ones == 1)),
                    "$onehot0" => bool_vec(Some(ones <= 1)),
                    _ => bool_vec(Some(unknown)),
                })
            }
            _ => None,
        }
    }

    /// Target of a cast expression.
    pub(crate) fn cast_target(&mut self, env: &Env, e: &SyntaxNode) -> Option<CastTo> {
        let first = e.children().next()?;
        match first.kind() {
            SyntaxKind::DataType => {
                let bare = first.children().next().is_none();
                match ast::first_token(&first).map(|t| t.kind()) {
                    Some(SyntaxKind::KwSigned) if bare => Some(CastTo::Sign(true)),
                    Some(SyntaxKind::KwUnsigned) if bare => Some(CastTo::Sign(false)),
                    _ => Some(CastTo::Ty(self.resolve_type(env, &first))),
                }
            }
            SyntaxKind::NameExpr => match self.lookup_expr(env, &first) {
                Some(Sym::Type(t)) => Some(CastTo::Ty(t)),
                _ => {
                    let w = self.eval_self(env, &first).as_i64()?;
                    cast_width(w)
                }
            },
            k if ast::is_expr(k) => {
                let w = self.eval_self(env, &first).as_i64()?;
                cast_width(w)
            }
            _ => None,
        }
    }

    pub(crate) fn call_target(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
    ) -> Option<(SyntaxNode, Vec<FrameId>)> {
        if let Some(Sym::Func { node, frames }) = self.member_subroutine(env, e) {
            return Some((node, frames));
        }
        let callee = ast::child(e, SyntaxKind::NameExpr)?;
        match self.lookup_subroutine(env, &callee)? {
            Sym::Func { node, frames } => Some((node, frames)),
            _ => None,
        }
    }

    pub(crate) fn function_return_ty(&mut self, frames: &[FrameId], f: &SyntaxNode) -> Ty {
        let env = Env {
            frames: frames.to_vec(),
            ..Env::default()
        };
        match ast::child(f, SyntaxKind::DataType) {
            Some(dt) => self.resolve_type(&env, &dt),
            None => Ty::logic(1, false),
        }
    }

    /// Runs a constant function call (LRM 13.4.3).
    fn call_function(&mut self, env: &Env, e: &SyntaxNode) -> Option<Value> {
        let (f, frames) = self.call_target(env, e)?;
        let fname = ast::name_of(&f)?;
        if self.reads.len() >= CONST_CALL_DEPTH {
            self.steps_left = Some(0);
            if !std::mem::replace(&mut self.too_deep, true) {
                let message = format!(
                    "constant function '{fname}' is called more than {CONST_CALL_DEPTH} levels deep"
                );
                self.diag(Code::ElabLimit, self.lib.span(e), message);
            }
            return None;
        }
        self.reads.push(Reads {
            frames: frames.clone(),
            names: HashMap::new(),
        });
        let value = self.run_function(env, e, &f, &fname, frames);
        self.reads.pop();
        value
    }

    /// A finished call of the same function with the same arguments whose
    /// outside names resolve the same way from `frames`.
    fn find_call(
        &mut self,
        key: &(SyntaxNode, u64),
        frames: &[FrameId],
        args: &[Value],
    ) -> Option<(Option<Value>, Vec<Diagnostic>, bool)> {
        let same: Vec<usize> = self
            .calls
            .get(key)?
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.args.len() == args.len() && c.args.iter().zip(args).all(|(a, b)| identical(a, b))
            })
            .map(|(i, _)| i)
            .collect();
        for i in same {
            let c = self.calls.get(key)?.get(i)?;
            let reads: Vec<(String, Option<Sym>)> = if c.frames == frames {
                Vec::new()
            } else {
                c.reads
                    .iter()
                    .map(|(n, s)| (n.clone(), s.clone()))
                    .collect()
            };
            let mut ok = true;
            for (name, sym) in &reads {
                if self.lookup_frames(frames, name) != *sym {
                    ok = false;
                    break;
                }
            }
            if ok {
                let c = self.calls.get(key)?.get(i)?;
                return Some((c.value.clone(), c.diags.clone(), c.exhausted));
            }
        }
        None
    }

    fn run_function(
        &mut self,
        env: &Env,
        e: &SyntaxNode,
        f: &SyntaxNode,
        fname: &str,
        frames: Vec<FrameId>,
    ) -> Option<Value> {
        let ret_ty = self.function_return_ty(&frames, f);
        let def_env = Env {
            frames,
            ..Env::default()
        };
        let formals = self.formals(&def_env, f);
        let actuals = self.actuals(&formals, e);
        let mut frame = Frame::default();
        let mut values = Vec::with_capacity(formals.len());
        for (Formal { name, ty, .. }, actual) in formals.iter().zip(&actuals) {
            let value = match actual {
                Some(Actual::Given(x)) => self.eval_to(env, x, ty),
                Some(Actual::Default(x)) => self.eval_to(&def_env, x, ty),
                None => Value::Logic(LogicVec::xs(ty.width().max(1))),
            };
            values.push(value.clone());
            frame.names.insert(
                name.clone(),
                Sym::Const {
                    value,
                    ty: Rc::new(ty.clone()),
                },
            );
        }
        frame.names.insert(
            fname.to_string(),
            Sym::Const {
                value: Value::Logic(LogicVec::xs(ret_ty.width().max(1))),
                ty: Rc::new(ret_ty.clone()),
            },
        );
        // LRM 13.4.3: a constant function has no side effects and reads only
        // its arguments and parameters defined before the call, so a call
        // with the same arguments whose outside names resolve the same way
        // has the same result.
        let key = (f.clone(), hash_args(&values));
        let span = self.lib.span(e);
        let outermost = self.steps_left.is_none();
        if let Some((value, diags, exhausted)) = self.find_call(&key, &def_env.frames, &values) {
            self.diags.extend(diags);
            if exhausted {
                if outermost {
                    self.step_limit(fname, span);
                } else {
                    self.steps_left = Some(0);
                }
            }
            return value;
        }
        let mut fenv = Env {
            locals: vec![frame],
            ..def_env
        };
        let mark = self.diags.len();
        // Nested calls share the steps of the outermost one, as in slang.
        if outermost {
            self.steps_left = Some(LOOP_BUDGET);
        }
        let body = body_items(f);
        let saved_ret = self.fn_result.replace(ret_ty.clone());
        let mut ret = None;
        for stmt in &body {
            match self.exec(&mut fenv, stmt) {
                Flow::Next => {}
                Flow::Return(v) => {
                    ret = v;
                    break;
                }
                Flow::Break | Flow::Continue => break,
            }
        }
        self.fn_result = saved_ret;
        let exhausted = self.steps_left == Some(0);
        if outermost {
            self.steps_left = None;
        } else if exhausted {
            return None;
        }
        let value = match ret {
            _ if exhausted => None,
            Some(v) => Some(v),
            None => match fenv.locals.first().and_then(|f| f.names.get(fname)) {
                Some(Sym::Const { value, .. }) => Some(value.clone()),
                _ => None,
            },
        }
        .map(|v| crate::elab::convert(v, &ret_ty));
        let reads = self
            .reads
            .last_mut()
            .map(|r| std::mem::take(&mut r.names))
            .unwrap_or_default();
        self.calls.entry(key).or_default().push(ConstCall {
            frames: fenv.frames,
            args: values,
            reads,
            value: value.clone(),
            diags: self.diags.get(mark..).unwrap_or_default().to_vec(),
            exhausted,
        });
        if exhausted {
            self.step_limit(fname, span);
        }
        value
    }

    fn step_limit(&mut self, fname: &str, span: Option<verilox_span::Span>) {
        if std::mem::take(&mut self.too_deep) {
            return;
        }
        self.diag(
            Code::ElabLimit,
            span,
            format!("constant function '{fname}' does not finish within {LOOP_BUDGET} steps"),
        );
    }

    /// The bits of a variable of a constant function that an assignment
    /// target names; `None` for bits outside it.
    fn const_place(&mut self, env: &Env, target: &SyntaxNode) -> Option<ConstPlace> {
        match target.kind() {
            SyntaxKind::NameExpr => {
                let name = ast::path_segments(target).pop()?;
                let (_, ty) = local(env, &name)?;
                let ty = Ty::clone(ty);
                Some(ConstPlace {
                    name,
                    lsb: 0,
                    ty,
                    part: None,
                })
            }
            SyntaxKind::ParenExpr => {
                let inner = ast::exprs(target).into_iter().next()?;
                self.const_place(env, &inner)
            }
            SyntaxKind::MemberExpr => {
                let base = ast::exprs(target).into_iter().next()?;
                let mut place = self.const_place(env, &base)?;
                let name = ast::name_of(target)?;
                let member = place.ty.members.iter().find(|m| m.name == name)?.clone();
                place.lsb = place.lsb.checked_add(member.offset)?;
                place.ty = member.ty;
                Some(place)
            }
            SyntaxKind::SelectExpr => {
                let sub = ast::exprs(target);
                let mut place = self.const_place(env, sub.first()?)?;
                if place.part.is_some() {
                    return None;
                }
                match self.pick(env, target, &sub, &place.ty)? {
                    Picked::Fixed { lsb, ty, .. } => {
                        place.lsb = place.lsb.checked_add(lsb)?;
                        place.ty = ty;
                        Some(place)
                    }
                    Picked::Partly {
                        lsb,
                        width,
                        below,
                        ty,
                        ..
                    } => {
                        place.lsb = place.lsb.checked_add(lsb)?;
                        place.ty = ty;
                        place.part = Some((below, width));
                        Some(place)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(crate) fn assign_var(
        &mut self,
        env: &mut Env,
        lhs: &SyntaxNode,
        rhs: &SyntaxNode,
        op: SyntaxKind,
    ) {
        use SyntaxKind::*;
        if let (NameExpr, Eq) = (lhs.kind(), op) {
            let Some(name) = ast::path_segments(lhs).pop() else {
                return;
            };
            if let Some(Sym::Const { ty, .. }) = self.lookup(env, &name) {
                let value = self.eval_to(env, rhs, &ty);
                set_var(env, &name, value);
            }
            return;
        }
        if lhs.kind() == ConcatExpr && op == Eq {
            let parts = ast::exprs(lhs);
            let places: Vec<_> = parts.iter().map(|p| self.const_place(env, p)).collect();
            let width = |p: &Option<ConstPlace>| p.as_ref().map_or(0, |p| total_width(&p.ty));
            let total = places.iter().map(width).fold(0, u32::saturating_add);
            let value = self.eval_to(env, rhs, &Ty::logic(total.max(1), false));
            let (Some(bits), true) = (flatten(&value), places.iter().all(Option::is_some)) else {
                return;
            };
            let mut top = total;
            for place in places.into_iter().flatten() {
                let w = total_width(&place.ty);
                top -= w;
                write_place(env, &place, &bits.part_select(Some(i64::from(top)), w));
            }
            return;
        }
        let Some(place) = self.const_place(env, lhs) else {
            return;
        };
        let value = if op == Eq {
            flatten(&self.eval_to(env, rhs, &place.ty))
        } else {
            read_place(env, &place).map(|old| {
                let own = self.shape(env, rhs);
                let shift = matches!(op, ShlEq | ShrEq | AShlEq | AShrEq);
                let (old, shape) = if shift {
                    (old.with_signed(place.ty.signed), own)
                } else {
                    let shape = Shape {
                        width: old.width().max(own.width).max(1),
                        signed: place.ty.signed && own.signed,
                    };
                    let old = old.with_signed(shape.signed).resize(shape.width);
                    (old, shape)
                };
                let r = self.eval_at(env, rhs, shape);
                let new = match op {
                    PlusEq => old.add(&r),
                    MinusEq => old.sub(&r),
                    StarEq => old.mul(&r),
                    SlashEq => old.div(&r),
                    PercentEq => old.rem(&r),
                    AmpEq => old.and(&r),
                    PipeEq => old.or(&r),
                    CaretEq => old.xor(&r),
                    ShlEq => old.shl(&r),
                    ShrEq => old.shr(&r),
                    AShlEq => old.ashl(&r),
                    _ => old.ashr(&r),
                };
                new.part_select(Some(0), total_width(&place.ty))
            })
        };
        if let Some(bits) = value {
            write_place(env, &place, &bits);
        }
    }

    fn incdec(&mut self, env: &mut Env, e: &SyntaxNode) {
        let Some(target) = ast::exprs(e).into_iter().next() else {
            return;
        };
        let Some(place) = self.const_place(env, &target) else {
            return;
        };
        let Some(v) = read_place(env, &place) else {
            return;
        };
        write_place(env, &place, &stepped(&v, e));
    }

    /// Runs a step expression such as `i++` or `i = i + 1` on `env`'s
    /// locals.
    pub(crate) fn step(&mut self, env: &mut Env, e: &SyntaxNode) {
        match e.kind() {
            SyntaxKind::IncDecExpr => self.incdec(env, e),
            SyntaxKind::AssignExpr => {
                let sub = ast::exprs(e);
                let op = ast::tokens(e)
                    .map(|t| t.kind())
                    .find(|k| is_assign_op(*k))
                    .unwrap_or(SyntaxKind::Eq);
                if let (Some(l), Some(r)) = (sub.first(), sub.get(1)) {
                    self.assign_var(env, l, r, op);
                }
            }
            _ => {}
        }
    }

    /// The value of a condition, with what evaluating it changes.
    fn eval_cond(&mut self, env: &mut Env, e: &SyntaxNode) -> Value {
        let value = self.eval_self(env, e);
        self.run_effects(env, e);
        value
    }

    fn run_effects(&mut self, env: &mut Env, e: &SyntaxNode) {
        for (x, always) in effects(e) {
            if always {
                self.step(env, &x);
                continue;
            }
            for name in ast::exprs(&x).first().map(roots).unwrap_or_default() {
                if let Some(ty) = local(env, &name).map(|(_, ty)| Rc::clone(ty)) {
                    set_var(env, &name, unset(&ty));
                }
            }
        }
    }

    /// Takes one step of the constant function evaluation in progress;
    /// false once it has none left.
    fn tick(&mut self) -> bool {
        match self.steps_left.as_mut() {
            Some(n) if *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        }
    }

    fn steps_remain(&self) -> bool {
        self.steps_left.is_some_and(|n| n > 0)
    }

    fn exec(&mut self, env: &mut Env, s: &SyntaxNode) -> Flow {
        use SyntaxKind::*;
        if !self.tick() {
            return Flow::Return(None);
        }
        match s.kind() {
            DataDecl => {
                let ty = match ast::child(s, DataType) {
                    Some(dt) => self.resolve_type(env, &dt),
                    None => Ty::logic(1, false),
                };
                let base = ty;
                for d in ast::children(s, Declarator) {
                    let Some(name) = ast::name_of(&d) else {
                        continue;
                    };
                    let mut ty = self.with_unpacked(env, &d, base.clone());
                    let count = ty.unpacked_sizes();
                    let count = count.iter().copied().fold(1, u32::saturating_mul);
                    if count > MAX_LOCAL_ELEMENTS {
                        ty = base.clone();
                    }
                    let value = match ast::exprs(&d).into_iter().next() {
                        Some(init) => self.eval_to(env, &init, &ty),
                        None => unset(&ty),
                    };
                    if let Some(f) = env.locals.last_mut() {
                        f.names.insert(
                            name,
                            Sym::Const {
                                value,
                                ty: Rc::new(ty.clone()),
                            },
                        );
                    }
                }
                Flow::Next
            }
            SeqBlock => {
                for c in s.children() {
                    if matches!(c.kind(), Name | EndLabel | Attribute) {
                        continue;
                    }
                    match self.exec(env, &c) {
                        Flow::Next => {}
                        other => return other,
                    }
                }
                Flow::Next
            }
            AssignStmt => {
                let sub = ast::exprs(s);
                let op = ast::tokens(s)
                    .map(|t| t.kind())
                    .find(|k| is_assign_op(*k))
                    .unwrap_or(Eq);
                let op = if op == Le { Eq } else { op };
                if let (Some(l), Some(r)) = (sub.first(), sub.last()) {
                    self.assign_var(env, l, r, op);
                }
                self.run_effects(env, s);
                Flow::Next
            }
            ExprStmt => {
                if let Some(e) = ast::exprs(s).into_iter().next() {
                    self.step(env, &e);
                }
                self.run_effects(env, s);
                Flow::Next
            }
            ReturnStmt => {
                let value = ast::exprs(s).into_iter().next();
                Flow::Return(value.map(|e| match self.fn_result.clone() {
                    Some(ty) => self.eval_to(env, &e, &ty),
                    None => self.eval_self(env, &e),
                }))
            }
            BreakStmt => Flow::Break,
            ContinueStmt => Flow::Continue,
            IfStmt => {
                let cond = ast::exprs(s).into_iter().next();
                let branches: Vec<SyntaxNode> = s
                    .children()
                    .filter(|c| !ast::is_expr(c.kind()) && c.kind() != Attribute)
                    .collect();
                let taken = cond.and_then(|c| truth(&self.eval_cond(env, &c)));
                match (taken, branches.first(), branches.get(1)) {
                    (Some(true), Some(t), _) => self.exec(env, t),
                    (Some(false), _, Some(e)) => self.exec(env, e),
                    _ => Flow::Next,
                }
            }
            CaseStmt => {
                let Some(sel) = ast::exprs(s).into_iter().next() else {
                    return Flow::Next;
                };
                let kind = case_kind(s);
                let labels = ast::children(s, CaseItem).flat_map(|i| ast::exprs(&i));
                let operands: Vec<SyntaxNode> = [sel.clone()].into_iter().chain(labels).collect();
                let common = self.common_shape(env, &operands);
                let other = self.eval_nonintegral(env, &sel);
                let value = self.eval_at(env, &sel, common);
                self.run_effects(env, &sel);
                let mut default = None;
                for item in ast::children(s, CaseItem) {
                    let stmt = item
                        .children()
                        .filter(|c| !ast::is_expr(c.kind()) && c.kind() != Attribute)
                        .last();
                    if ast::has_token(&item, KwDefault) {
                        default = stmt;
                        continue;
                    }
                    let hit = ast::exprs(&item).iter().any(|l| match &other {
                        Some(v) => values_match(v, &self.eval_self(env, l)),
                        None => self.label_matches(env, &value, l, kind, common),
                    });
                    if hit {
                        return stmt.map_or(Flow::Next, |st| self.exec(env, &st));
                    }
                }
                default.map_or(Flow::Next, |st| self.exec(env, &st))
            }
            ForStmt => {
                env.locals.push(Frame::default());
                for init in ast::children(s, ForInit) {
                    let sub = ast::exprs(&init);
                    if let Some(dt) = ast::child(&init, DataType) {
                        let ty = self.resolve_type(env, &dt);
                        if let (Some(name), Some(v)) = (ast::name_of(&init), sub.first()) {
                            let value = self.eval_to(env, v, &ty);
                            if let Some(f) = env.locals.last_mut() {
                                f.names.insert(
                                    name,
                                    Sym::Const {
                                        value,
                                        ty: Rc::new(ty),
                                    },
                                );
                            }
                        }
                    } else if let (Some(l), Some(r)) = (sub.first(), sub.get(1)) {
                        self.assign_var(env, l, r, Eq);
                    }
                }
                let Parts {
                    cond, steps, body, ..
                } = Parts::of(s);
                let mut flow = Flow::Next;
                while self.steps_remain() {
                    if let Some(c) = &cond {
                        if truth(&self.eval_cond(env, c)) != Some(true) {
                            break;
                        }
                    }
                    if let Some(b) = &body {
                        match self.exec(env, b) {
                            Flow::Break => break,
                            Flow::Return(v) => {
                                flow = Flow::Return(v);
                                break;
                            }
                            _ => {}
                        }
                    }
                    for st in &steps {
                        self.step(env, st);
                    }
                    self.tick();
                }
                env.locals.pop();
                flow
            }
            ForeachStmt => {
                let Some(indexes) = self.indexes(env, s) else {
                    for name in changed(s) {
                        if let Some(ty) = local(env, &name).map(|(_, ty)| Rc::clone(ty)) {
                            set_var(env, &name, unset(&ty));
                        }
                    }
                    return Flow::Next;
                };
                let body = s
                    .children()
                    .filter(|c| !matches!(c.kind(), ForeachVars | Attribute))
                    .last();
                env.locals.push(Frame::default());
                let mut flow = Flow::Next;
                let mut n = 0;
                while self.steps_remain() {
                    let Some(values) = index_values(&indexes, n) else {
                        break;
                    };
                    n += 1;
                    if let Some(f) = env.locals.last_mut() {
                        for (i, value) in indexes.iter().zip(values) {
                            f.names.insert(i.name.clone(), index_const(value));
                        }
                    }
                    match body.as_ref().map(|b| self.exec(env, b)) {
                        Some(Flow::Break) => break,
                        Some(Flow::Return(v)) => {
                            flow = Flow::Return(v);
                            break;
                        }
                        _ => {}
                    }
                    self.tick();
                }
                env.locals.pop();
                flow
            }
            WhileStmt | RepeatStmt | DoWhileStmt | ForeverStmt => {
                let cond = ast::exprs(s).into_iter().next();
                let body = s.children().find(|c| !ast::is_expr(c.kind()));
                let mut remaining = if s.kind() == RepeatStmt {
                    cond.as_ref()
                        .and_then(|c| self.eval_self(env, c).as_i64())
                        .unwrap_or(0)
                } else {
                    i64::MAX
                };
                let mut first = s.kind() == DoWhileStmt;
                while self.steps_remain() && remaining > 0 {
                    if matches!(s.kind(), WhileStmt | DoWhileStmt) && !first {
                        match cond.as_ref().map(|c| self.eval_cond(env, c)) {
                            Some(v) if truth(&v) == Some(true) => {}
                            _ => break,
                        }
                    }
                    first = false;
                    if let Some(b) = &body {
                        match self.exec(env, b) {
                            Flow::Break => break,
                            Flow::Return(v) => return Flow::Return(v),
                            _ => {}
                        }
                    }
                    remaining -= 1;
                    self.tick();
                }
                Flow::Next
            }
            _ => Flow::Next,
        }
    }

    /// Type of a `DataType` node.
    pub(crate) fn resolve_type(&mut self, env: &Env, dt: &SyntaxNode) -> Ty {
        use SyntaxKind::*;
        let first = ast::first_token(dt).map(|t| t.kind());
        let mut ty = if let Some(st) = ast::child(dt, StructType) {
            self.struct_type(env, &st)
        } else if let Some(et) = ast::child(dt, EnumType) {
            self.enum_type(env, &et)
        } else if let Some(tn) = ast::child(dt, TypeName) {
            let segs = ast::path_segments(&tn);
            let found = match segs.as_slice() {
                [name] => self.lookup(env, name),
                [pkg, name] => self.package_sym(pkg, name),
                _ => None,
            };
            match (found, segs.as_slice()) {
                (Some(Sym::Type(t)), _) => t,
                (None, [name]) => {
                    self.unknown_type(&tn, name);
                    Ty::logic(1, false)
                }
                _ => Ty::logic(1, false),
            }
        } else {
            match first {
                Some(KwBit) => Ty::simple(Base::Bit, 1, false),
                Some(KwReg) => Ty::simple(Base::Reg, 1, false),
                Some(KwByte) => Ty::simple(Base::Byte, 8, true),
                Some(KwShortint) => Ty::simple(Base::Shortint, 16, true),
                Some(KwInt) => Ty::simple(Base::Int, 32, true),
                Some(KwLongint) => Ty::simple(Base::Longint, 64, true),
                Some(KwInteger) => Ty::simple(Base::Integer, 32, true),
                Some(KwTime) => Ty::simple(Base::Time, 64, false),
                Some(KwReal | KwRealtime) => Ty::simple(Base::Real, 64, true),
                Some(KwShortreal) => Ty::simple(Base::Shortreal, 32, true),
                Some(KwString) => Ty::simple(Base::String, 0, false),
                Some(kw @ (KwChandle | KwEvent)) => {
                    let mut ty = Ty::simple(Base::Other, 0, false);
                    ty.name = Some(if kw == KwEvent { "event" } else { "chandle" }.into());
                    ty
                }
                Some(KwVoid) => Ty::simple(Base::Other, 0, false),
                Some(KwType) => self.type_op_ty(env, dt),
                _ => Ty::simple(Base::Logic, 1, false),
            }
        };
        if ast::has_token(dt, KwSigned) {
            ty.signed = true;
        } else if ast::has_token(dt, KwUnsigned) {
            ty.signed = false;
        }
        let dims: Vec<(i64, i64)> = ast::children(dt, PackedDim)
            .filter_map(|d| self.dim_range(env, &d))
            .collect();
        if !dims.is_empty() {
            if ty.packed.is_empty()
                && ty.elem_width > 1
                && !matches!(ty.base, Base::Struct | Base::Union | Base::Enum)
            {
                ty.packed.push((i64::from(ty.elem_width) - 1, 0));
                ty.elem_width = 1;
            }
            let count = dims.len() as u32;
            ty.elem_name = match (ty.name.take(), ty.elem_name.take()) {
                (Some(name), _) if ty.unpacked.is_empty() => Some(Box::new((name, count))),
                (None, Some(mut elem)) => {
                    elem.1 += count;
                    Some(elem)
                }
                _ => None,
            };
            let mut all = dims;
            all.extend(ty.packed.iter().copied());
            let saved = std::mem::replace(&mut ty.packed, all);
            if ty.width() > MAX_WIDTH {
                ty.packed = saved;
                self.wide_type(dt);
            }
        }
        if ty.width() > MAX_WIDTH {
            self.wide_type(dt);
            ty = Ty::logic(1, false);
        }
        ty
    }

    /// LRM 6.23: `type(data_type)` is that type, `type(expr)` the type of
    /// the expression.
    fn type_op_ty(&mut self, env: &Env, dt: &SyntaxNode) -> Ty {
        if let Some(inner) = ast::child(dt, SyntaxKind::DataType) {
            return self.resolve_type(env, &inner);
        }
        let Some(x) = ast::exprs(dt).into_iter().next() else {
            return Ty::logic(1, false);
        };
        if let Some(Sym::Type(t)) = self.lookup_expr(env, &x) {
            return t;
        }
        match self.expr_ty(env, &x) {
            Some(t) => t,
            None => {
                let s = self.shape(env, &x);
                Ty::logic(s.width, s.signed)
            }
        }
    }

    pub(crate) fn type_ref_ty(&mut self, env: &Env, e: &SyntaxNode) -> Ty {
        match ast::child(e, SyntaxKind::DataType) {
            Some(dt) => self.resolve_type(env, &dt),
            None => Ty::logic(1, false),
        }
    }

    /// LRM 6.23: an equality operator between two `type(...)` operands tells
    /// whether the types match.
    pub(crate) fn type_compare(&mut self, env: &Env, e: &SyntaxNode) -> Option<bool> {
        use SyntaxKind::*;
        if e.kind() != BinaryExpr {
            return None;
        }
        let sub = ast::exprs(e);
        let [a, b] = sub.as_slice() else {
            return None;
        };
        if a.kind() != TypeRefExpr || b.kind() != TypeRefExpr {
            return None;
        }
        let same = types_match(&self.type_ref_ty(env, a), &self.type_ref_ty(env, b));
        match ast::operator(e)? {
            EqEq | EqEqEq => Some(same),
            BangEq | BangEqEq => Some(!same),
            _ => None,
        }
    }

    fn wide_type(&mut self, dt: &SyntaxNode) {
        let span = self.lib.span(dt);
        self.diag(
            Code::WidthLimit,
            span,
            format!("packed type is wider than {MAX_WIDTH} bits"),
        );
    }

    /// Range of a `[l:r]` or `[n]` dimension; `None` for one that is not
    /// constant or is wider than [`MAX_WIDTH`].
    pub(crate) fn dim_range(&mut self, env: &Env, d: &SyntaxNode) -> Option<(i64, i64)> {
        let sub = ast::exprs(d);
        for x in &sub {
            self.const_names(env, x, false);
        }
        let l = self.eval_self(env, sub.first()?).as_i64()?;
        let range = match sub.get(1) {
            Some(r) => (l, self.eval_self(env, r).as_i64()?),
            None if d.kind() == SyntaxKind::UnpackedDim => (0, l.saturating_sub(1)),
            None => (l.saturating_sub(1), 0),
        };
        let size = range.0.abs_diff(range.1).saturating_add(1);
        if size > u64::from(MAX_WIDTH) {
            let span = self.lib.span(d);
            self.diag(
                Code::WidthLimit,
                span,
                format!(
                    "dimension [{}:{}] has {size} elements, more than {MAX_WIDTH}",
                    range.0, range.1
                ),
            );
            return None;
        }
        Some(range)
    }

    fn struct_type(&mut self, env: &Env, st: &SyntaxNode) -> Ty {
        let union = ast::has_token(st, SyntaxKind::KwUnion);
        let packed = ast::has_token(st, SyntaxKind::KwPacked);
        let mut members = Vec::new();
        for m in ast::children(st, SyntaxKind::StructMember) {
            let ty = match ast::child(&m, SyntaxKind::DataType) {
                Some(dt) => self.resolve_type(env, &dt),
                None => Ty::logic(1, false),
            };
            for d in ast::children(&m, SyntaxKind::Declarator) {
                if let Some(name) = ast::name_of(&d) {
                    // LRM 7.2.2: only unpacked structures give members a default.
                    let init = ast::exprs(&d).into_iter().last().filter(|_| packed);
                    let at = init.and_then(|x| self.lib.span(&x));
                    if let Some(span) = at.filter(|s| self.const_seen.insert(*s)) {
                        let message =
                            format!("member '{name}' of a packed structure has a default value");
                        self.diag(Code::PackedInit, Some(span), message);
                    }
                    members.push(Member {
                        name,
                        ty: self.with_unpacked(env, &d, ty.clone()),
                        offset: 0,
                    });
                }
            }
        }
        let width = if union {
            members
                .iter()
                .map(|m| total_width(&m.ty))
                .max()
                .unwrap_or(0)
        } else {
            let mut offset = 0u32;
            for m in members.iter_mut().rev() {
                m.offset = offset;
                offset = offset.saturating_add(total_width(&m.ty));
            }
            offset
        };
        let base = if union { Base::Union } else { Base::Struct };
        // LRM 7.3.2: the tag holds the index of any member.
        let tag_width = if union && ast::has_token(st, SyntaxKind::KwTagged) {
            u32::try_from(members.len().saturating_sub(1))
                .map_or(32, |n| u32::BITS - n.leading_zeros())
        } else {
            0
        };
        let width = width.saturating_add(tag_width);
        let mut t = Ty::simple(base, width, ast::has_token(st, SyntaxKind::KwSigned));
        t.tag_width = tag_width;
        t.is_packed = packed;
        t.four_state = members.iter().any(|m| m.ty.four_state);
        t.members = members.into();
        t
    }

    /// LRM 6.19: a sized literal enum value must have the size of the base.
    fn enum_value_size(&mut self, env: &Env, x: &SyntaxNode, name: &str, width: u32) {
        let sized = x.kind() == SyntaxKind::LiteralExpr
            && ast::first_token(x).is_some_and(|t| t.kind() == SyntaxKind::IntLiteral)
            && ast::has_token(x, SyntaxKind::IntegerBase);
        if !sized {
            return;
        }
        let Some(size) = flatten(&self.eval_self(env, x)).map(|v| v.width()) else {
            return;
        };
        if size != width {
            let span = self.lib.span(x);
            self.diag(
                Code::EnumValue,
                span,
                format!(
                    "value of enum constant '{name}' is {size} bits wide, its base type {width}"
                ),
            );
        }
    }

    fn enum_type(&mut self, env: &Env, et: &SyntaxNode) -> Ty {
        let mut base = match ast::child(et, SyntaxKind::DataType) {
            Some(dt) => self.resolve_type(env, &dt),
            None => Ty::int(),
        };
        let width = base.width().max(1);
        let mut values: Vec<(String, LogicVec)> = Vec::new();
        let mut next = LogicVec::zeros(width).with_signed(base.signed);
        let one = LogicVec::from_u64(width, 1, base.signed);
        let mut seen: HashMap<String, String> = HashMap::new();
        for en in ast::children(et, SyntaxKind::Enumerator) {
            let Some(name) = ast::name_of(&en) else {
                continue;
            };
            let init = ast::exprs(&en);
            let has_eq = ast::has_token(&en, SyntaxKind::Eq);
            let value_expr = if has_eq { init.last() } else { None };
            let range_exprs = if has_eq {
                &init[..init.len().saturating_sub(1)]
            } else {
                &init[..]
            };
            let names: Vec<String> = if ast::has_token(&en, SyntaxKind::LBracket) {
                let nums: Vec<i64> = range_exprs
                    .iter()
                    .filter_map(|x| self.eval_self(env, x).as_i64())
                    .collect();
                match nums.as_slice() {
                    [n] => (0..*n)
                        .take(1 << 16)
                        .map(|i| format!("{name}{i}"))
                        .collect(),
                    [a, b] if a <= b => (*a..=*b)
                        .take(1 << 16)
                        .map(|i| format!("{name}{i}"))
                        .collect(),
                    [a, b] => (*b..=*a)
                        .rev()
                        .take(1 << 16)
                        .map(|i| format!("{name}{i}"))
                        .collect(),
                    _ => vec![name.clone()],
                }
            } else {
                vec![name.clone()]
            };
            for (k, n) in names.into_iter().enumerate() {
                if let (0, Some(x)) = (k, value_expr) {
                    self.enum_value_size(env, x, &n, width);
                }
                let v = match (k, value_expr) {
                    (0, Some(x)) => match self.eval_to(env, x, &base) {
                        Value::Logic(v) => v,
                        _ => next.clone(),
                    },
                    _ => next.clone(),
                };
                let key = v.to_binary_string();
                match seen.get(&key) {
                    Some(prev) => {
                        let msg = format!("enum value of '{n}' duplicates '{prev}'");
                        let span = self.lib.span(&en);
                        self.diag(Code::EnumDup, span, msg);
                    }
                    None => {
                        seen.insert(key, n.clone());
                    }
                }
                next = v.add(&one);
                values.push((n, v));
            }
        }
        base.base = Base::Enum;
        base.enum_values = values.into();
        base.enum_origin = self.lib.span(et);
        base.name = None;
        base.elem_name = None;
        base
    }
}

/// Whether an increment or decrement gives the value after it: `++i`.
pub(crate) fn is_prefix(e: &SyntaxNode) -> bool {
    e.children_with_tokens()
        .find(|c| !c.kind().is_trivia())
        .is_some_and(|c| matches!(c.kind(), SyntaxKind::PlusPlus | SyntaxKind::MinusMinus))
}

/// `v` after the increment or decrement `e`.
fn stepped(v: &LogicVec, e: &SyntaxNode) -> LogicVec {
    let one = LogicVec::from_u64(v.width(), 1, v.is_signed());
    match ast::has_token(e, SyntaxKind::PlusPlus) {
        true => v.add(&one),
        false => v.sub(&one),
    }
}

/// Most constant function calls inside each other. Each takes up to 14 KB of
/// stack in a release build.
const CONST_CALL_DEPTH: usize = 64;

/// Bits of a variable of a constant function: those of a value of type `ty`
/// from bit `lsb` of the variable. With a `part`, only that many bits from
/// that one on are in the variable, and `lsb` is where they start.
struct ConstPlace {
    name: String,
    lsb: u32,
    ty: Ty,
    part: Option<(u32, u32)>,
}

/// Most elements of an array in a constant function: each read copies it.
const MAX_LOCAL_ELEMENTS: u32 = 1 << 12;

/// The value of a variable that has none yet: x, or 0 for a 2-state type.
fn unset(ty: &Ty) -> Value {
    if ty.unpacked.is_empty() {
        return match ty {
            t if t.is_real() => Value::Real(0.0),
            t if t.is_string() => Value::Str(String::new()),
            t => Value::Logic(fit(&LogicVec::xs(t.width().max(1)), t)),
        };
    }
    let count = ty.unpacked_sizes().first().copied().unwrap_or(0);
    let elem = unset(&select_elem(ty));
    Value::Array((0..count).map(|_| elem.clone()).collect())
}

fn local<'e>(env: &'e Env, name: &str) -> Option<(&'e Value, &'e Rc<Ty>)> {
    env.locals
        .iter()
        .rev()
        .find_map(|f| match f.names.get(name) {
            Some(Sym::Const { value, ty }) => Some((value, ty)),
            _ => None,
        })
}

/// Position in an array of `count` elements, the leftmost in the highest
/// bits, of the one that holds bits `lsb..lsb + width`, and the first of
/// those bits in it.
fn element_at(count: usize, each: u32, lsb: u32, width: u32) -> Option<(usize, u32)> {
    let (k, at) = (lsb.checked_div(each)?, lsb.checked_rem(each)?);
    if at.checked_add(width)? > each {
        return None;
    }
    Some((count.checked_sub(1)?.checked_sub(k as usize)?, at))
}

fn load(value: &Value, ty: &Ty, lsb: u32, width: u32) -> Option<LogicVec> {
    if let Value::Array(items) = value {
        let elem = select_elem(ty);
        if let Some((i, at)) = element_at(items.len(), total_width(&elem), lsb, width) {
            return load(items.get(i)?, &elem, at, width);
        }
    }
    Some(flatten(value)?.part_select(Some(i64::from(lsb)), width))
}

fn store(value: &mut Value, ty: &Ty, lsb: u32, bits: &LogicVec) {
    if let Value::Array(items) = value {
        let elem = select_elem(ty);
        let at = element_at(items.len(), total_width(&elem), lsb, bits.width());
        if let Some((item, at)) = at.and_then(|(i, at)| Some((items.get_mut(i)?, at))) {
            return store(item, &elem, at, bits);
        }
    }
    let Some(mut all) = flatten(value) else {
        return;
    };
    for k in 0..bits.width() {
        let at = lsb.saturating_add(k);
        if at < all.width() {
            all.set(at, bits.get(k));
        }
    }
    *value = unflatten(&all, ty);
}

fn read_place(env: &Env, place: &ConstPlace) -> Option<LogicVec> {
    let (value, ty) = local(env, &place.name)?;
    let width = total_width(&place.ty);
    let Some((below, part)) = place.part else {
        return load(value, ty, place.lsb, width);
    };
    let found = load(value, ty, place.lsb, part)?;
    let mut all = LogicVec::xs(width);
    for k in 0..part {
        all.set(below.saturating_add(k), found.get(k));
    }
    Some(all)
}

fn write_place(env: &mut Env, place: &ConstPlace, bits: &LogicVec) {
    for f in env.locals.iter_mut().rev() {
        if let Some(Sym::Const { value, ty }) = f.names.get_mut(&place.name) {
            match place.part {
                Some((below, width)) => {
                    let bits = bits.part_select(Some(i64::from(below)), width);
                    store(value, ty, place.lsb, &bits);
                }
                None => store(value, ty, place.lsb, bits),
            }
            return;
        }
    }
}

/// The value of type `ty` with these bits, the reverse of `flatten`.
fn unflatten(bits: &LogicVec, ty: &Ty) -> Value {
    if ty.unpacked.is_empty() {
        return Value::Logic(bits.clone().with_signed(ty.signed));
    }
    let elem = select_elem(ty);
    let width = total_width(&elem);
    let count = ty.unpacked_sizes().first().copied().unwrap_or(0);
    let item = |k: u32| {
        let at = i64::from(count - 1 - k) * i64::from(width);
        unflatten(&bits.part_select(Some(at), width), &elem)
    };
    Value::Array((0..count).map(item).collect())
}

/// Element type selected by one index: the next unpacked dimension, or the
/// next packed one.
/// An unpacked array, a structure or a packed array of structures.
pub(crate) fn is_aggregate(t: &Ty) -> bool {
    !t.unpacked.is_empty() || (t.base == Base::Struct && !t.members.is_empty())
}

pub(crate) fn same_type(a: &Ty, b: &Ty) -> bool {
    a.base == b.base
        && a.signed == b.signed
        && a.elem_width == b.elem_width
        && a.packed == b.packed
        && a.unpacked == b.unpacked
        && (Arc::ptr_eq(&a.members, &b.members) || a.members == b.members)
}

pub(crate) fn select_elem(t: &Ty) -> Ty {
    let mut e = t.clone();
    e.name = None;
    if !e.unpacked.is_empty() {
        e.unpacked.remove(0);
        return e;
    }
    if !e.packed.is_empty() {
        e.packed.remove(0);
        e.elem_name = None;
        e.signed = false;
        e.enum_values = Arc::default();
        if e.packed.is_empty() && e.members.is_empty() {
            return Ty::logic(e.elem_width, false);
        }
        return e;
    }
    Ty::logic(1, false)
}

fn cast_width(w: i64) -> Option<CastTo> {
    let w = u32::try_from(w).ok().filter(|w| *w <= MAX_WIDTH)?;
    Some(CastTo::Width(w.max(1)))
}

pub(crate) enum CastTo {
    Ty(Ty),
    Width(u32),
    Sign(bool),
}

/// Items of an assignment pattern: `key: value` pairs keep the key
/// expression, which names a member or gives an index.
#[derive(Default)]
pub(crate) struct PatternItems {
    pub(crate) positional: Vec<SyntaxNode>,
    pub(crate) keyed: Vec<(SyntaxNode, SyntaxNode)>,
    pub(crate) default: Option<SyntaxNode>,
}

enum Flow {
    Next,
    Break,
    Continue,
    Return(Option<Value>),
}

pub(crate) fn is_assign_op(k: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        k,
        Eq | Le
            | PlusEq
            | MinusEq
            | StarEq
            | SlashEq
            | PercentEq
            | AmpEq
            | PipeEq
            | CaretEq
            | ShlEq
            | ShrEq
            | AShlEq
            | AShrEq
    )
}

fn set_var(env: &mut Env, name: &str, value: Value) {
    for f in env.locals.iter_mut().rev() {
        if let Some(Sym::Const { value: v, .. }) = f.names.get_mut(name) {
            *v = value;
            return;
        }
    }
}

fn real_of(v: Value) -> Option<f64> {
    match v {
        Value::Real(r) => Some(r),
        Value::Logic(l) => {
            let r = to_f64(&l);
            (!r.is_nan()).then_some(r)
        }
        Value::Str(_) | Value::Array(_) => None,
    }
}

fn put_bits(out: &mut LogicVec, offset: u32, v: &LogicVec) {
    for i in 0..v.width() {
        if let Some(pos) = offset.checked_add(i).filter(|p| *p < out.width()) {
            out.set(pos, v.get(i));
        }
    }
}

fn and3(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn or3(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}
