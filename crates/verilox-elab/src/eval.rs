// SPDX-License-Identifier: Apache-2.0
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use num_bigint::BigUint;
use verilox_const::{
    parse_decimal, parse_literal, Base as LitBase, Bit, LiteralError, LogicVec, MAX_WIDTH,
};
use verilox_diag::{Code, Diagnostic};
use verilox_hir::internal as ast;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::check::Res;
use crate::elab::{convert, fit, to_f64, truth, two_state, values_match, Elab};
use crate::inline::{body_items, types_argument, Actual, Formal, Header};
use crate::ir::CaseKind;
use crate::lower::{case_kind, flatten, is_dollar, is_relation, takes_type, total_width, Picked};
use crate::pattern::target_pattern;
use crate::scope::{Env, Frame, FrameId, ItemArg, ItemUse, Names, Sym};
use crate::ty::{dim_size, place, types_match, Base, Member, Ty, Value};
use crate::unroll::{effects, index_const, index_values, Parts};

/// Steps, statements and loop iterations, that one constant function call may
/// take. A fuzzer reaches the limit often, so its build has a lower one.
const LOOP_BUDGET: u64 = if cfg!(fuzzing) { 1_000 } else { 500_000 };

/// Most members of a structure, counted through the structures in it, and how
/// deep they nest.
const MAX_MEMBERS: u32 = 1 << 16;
const MAX_MEMBER_DEPTH: u32 = 256;

/// Names a constant function call looked up outside its locals, with what
/// they resolved to from its declaring scope.
pub(crate) struct Reads {
    pub frames: Vec<FrameId>,
    pub names: Names<Option<Sym>>,
}

/// A finished constant function call: its declaring scope, its arguments,
/// the outside names it read, its value, the diagnostics its body reported,
/// what had no value in it and whether it ran out of steps.
pub(crate) struct ConstCall {
    frames: Vec<FrameId>,
    args: Vec<Rc<Value>>,
    reads: Names<Option<Sym>>,
    value: Option<Value>,
    diags: Vec<Diagnostic>,
    missing: Option<Missing>,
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

fn hash_args(args: &[Rc<Value>]) -> u64 {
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
    let v = v.clone().with_signed(shape.signed);
    if v.width() == shape.width {
        return v;
    }
    v.resize(shape.width.max(1))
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

/// LRM 5.7.1: whether a literal takes the width of its context from its
/// leftmost bit: `'1`, or an unsized one that starts with x or z.
pub(crate) fn fills_context(e: &SyntaxNode, v: &LogicVec) -> bool {
    let known = v.get(v.width() - 1).is_known();
    e.kind() == SyntaxKind::LiteralExpr
        && match known {
            true => v.width() == 1 && ast::has_token(e, SyntaxKind::UnbasedUnsized),
            false => !ast::has_token(e, SyntaxKind::IntLiteral),
        }
}

/// What a literal stands for in every context.
pub(crate) enum Literal {
    Bits(LogicVec),
    /// Extended to the width of a context from its leftmost bit (LRM 5.7.1).
    Fill(LogicVec),
    /// The characters of a string.
    Str(Vec<u8>),
    Real(f64),
    Unknown,
}

impl Literal {
    fn new(e: &SyntaxNode) -> Literal {
        let first = ast::first_text(e).unwrap_or_default();
        match ast::token_kinds(e).next() {
            Some(SyntaxKind::StringLiteral) => Literal::Str(literal_bytes(first)),
            Some(SyntaxKind::RealLiteral) => first
                .replace('_', "")
                .parse()
                .map_or(Literal::Unknown, Literal::Real),
            _ => match literal_value(&ast::text(e)) {
                Some((v, _)) if fills_context(e, &v) => Literal::Fill(v),
                Some((v, _)) => Literal::Bits(v),
                None => Literal::Unknown,
            },
        }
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

/// The characters of a string literal, with what its escape sequences stand
/// for (LRM 5.9.1).
fn literal_bytes(text: &str) -> Vec<u8> {
    let quote = if text.starts_with("\"\"\"") {
        "\"\"\""
    } else {
        "\""
    };
    let text = text.strip_prefix(quote).unwrap_or(text);
    let text = text.strip_suffix(quote).unwrap_or(text).as_bytes();
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while let Some(&byte) = text.get(at) {
        at += 1;
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let (skip, radix, most) = match text.get(at) {
            Some(b'0'..=b'7') => (0, 8, 3),
            Some(b'x') => (1, 16, 2),
            _ => (0, 0, 0),
        };
        let digits = text.iter().skip(at + skip).take(most);
        let digits = digits.map_while(|&d| char::from(d).to_digit(radix));
        let (code, count) = digits.fold((0, 0), |(v, n), d| (v * radix + d, n + 1));
        if count > 0 {
            out.push(code as u8);
            at += skip + count;
            continue;
        }
        let tail = text.get(at..).unwrap_or_default();
        at += 1;
        match tail {
            [b'n', ..] => out.push(b'\n'),
            [b't', ..] => out.push(b'\t'),
            [b'v', ..] => out.push(0x0b),
            [b'f', ..] => out.push(0x0c),
            [b'a', ..] => out.push(0x07),
            [b'\r', b'\n', ..] => at += 1,
            [b'\n', ..] | [] => {}
            [c, ..] => out.push(*c),
        }
    }
    out
}

/// The text that bits stand for, 8 for each character (LRM 6.16).
pub(crate) fn bits_text(bits: &LogicVec) -> String {
    let byte = |k: u32| {
        (0..8).fold(0u8, |b, i| {
            b | u8::from(bits.get(k * 8 + i) == Bit::One) << i
        })
    };
    let bytes = (0..bits.width().div_ceil(8)).rev().map(byte);
    text_of(bytes.filter(|&b| b != 0).collect())
}

pub(crate) fn text_of(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect())
}

/// A string as bits: 8 per character, the first character most significant
/// (LRM 5.9).
pub(crate) fn string_bits(s: &str) -> LogicVec {
    byte_bits(s.as_bytes())
}

fn byte_bits(bytes: &[u8]) -> LogicVec {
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

/// The first part of an expression that has to be constant found to have no
/// value.
#[derive(Clone)]
pub(crate) enum Missing {
    /// It is reported already.
    Reported,
    /// `what` is a signal, or else something that is not evaluated.
    Part {
        node: SyntaxNode,
        what: String,
        signal: bool,
    },
}

impl Elab<'_> {
    /// Evaluates what has to be constant, and reports the first part of it
    /// that has no value.
    pub(crate) fn constant<T>(&mut self, eval: impl FnOnce(&mut Self) -> T) -> T {
        let watched = std::mem::replace(&mut self.watched, true);
        let outer = self.missing.take();
        let value = eval(self);
        let found = std::mem::replace(&mut self.missing, outer);
        self.watched = watched;
        if let Some(Missing::Part { node, what, signal }) = found {
            let span = self.lib.span(&node);
            let (code, message) = match signal {
                true => (Code::NotConst, format!("{what} is not constant")),
                false => (
                    Code::ConstUnknown,
                    format!("{what} is not evaluated, so the constant is unknown"),
                ),
            };
            self.diag(code, span, message);
        }
        value
    }

    /// LRM 11.4.12.1: reports a replication whose count is negative or
    /// unknown, or 0 outside a concatenation.
    pub(crate) fn bad_count(&mut self, e: &SyntaxNode, count: &Value) -> bool {
        let inside =
            |p: SyntaxNode| matches!(p.kind(), SyntaxKind::ConcatExpr | SyntaxKind::StreamingExpr);
        let message = match count.as_i64() {
            Some(0) if e.parent().is_some_and(inside) => return false,
            Some(0) => "replication count is 0 outside a concatenation".to_string(),
            Some(n) if n < 0 => format!("replication count is {n}, it must not be negative"),
            Some(_) => return false,
            None => "replication count is unknown".to_string(),
        };
        // A count may come from a constant that has no value.
        if !self.diags.iter().any(|d| d.code == Code::ConstUnknown) {
            let span = self.lib.span(e);
            self.diag(Code::ReplicationCount, span, message);
        }
        true
    }

    /// Reports `x` when it has to be constant and is not.
    pub(crate) fn needs_constant(&mut self, env: &Env, x: &SyntaxNode) {
        if self.is_const(env, x) {
            return;
        }
        match self.watched {
            true => self.eval_self(env, x),
            false => self.constant(|me| me.eval_self(env, x)),
        };
    }

    /// Notes `e` as the part of the constant being evaluated that has no
    /// value.
    pub(crate) fn no_value(&mut self, env: &Env, e: &SyntaxNode) {
        use SyntaxKind::*;
        if !self.watched || self.missing.is_some() {
            return;
        }
        let kind = match e.kind() {
            LiteralExpr => ast::first_token(e).map_or(Error, |t| t.kind()),
            kind => kind,
        };
        let found = match kind {
            // The literal itself is an error.
            IntLiteral | IntegerBase | Error => Missing::Reported,
            NameExpr => self.no_constant(env, e),
            CallExpr => match ast::child(e, NameExpr) {
                Some(name) if self.lookup_subroutine(env, &name).is_none() => {
                    match self.no_constant(env, &name) {
                        Missing::Part { .. } => self.unevaluated(e, false),
                        reported => reported,
                    }
                }
                _ => self.unevaluated(e, false),
            },
            AssignPatternExpr if self.is_wrong_count(e) => Missing::Reported,
            _ => match self.resolve(env, e) {
                Some(Res::Missing(message)) => {
                    self.missing(e, message);
                    Missing::Reported
                }
                found => self.unevaluated(e, matches!(found, Some(Res::Signal { .. }))),
            },
        };
        self.missing = Some(found);
    }

    fn is_wrong_count(&self, pattern: &SyntaxNode) -> bool {
        let span = self.lib.span(pattern);
        let mut wrong = self.diags.iter().filter(|d| d.code == Code::PatternCount);
        wrong.any(|d| Some(d.span) == span)
    }

    fn unevaluated(&self, e: &SyntaxNode, signal: bool) -> Missing {
        let text = ast::text(e);
        let what = match text.char_indices().nth(40) {
            Some((i, _)) => format!("'{}...'", &text[..i]),
            None => format!("'{text}'"),
        };
        Missing::Part {
            node: e.clone(),
            what,
            signal,
        }
    }

    fn no_constant(&mut self, env: &Env, e: &SyntaxNode) -> Missing {
        let message = match self.resolve(env, e) {
            Some(Res::Missing(message)) => message,
            Some(Res::Signal { .. }) => return self.unevaluated(e, true),
            found => {
                let segs = ast::path_segments(e);
                let known = match segs.as_slice() {
                    [_] => found.is_some(),
                    [scope, _] => self.package_frame(scope).is_some(),
                    _ => true,
                };
                if known || segs.first().is_some_and(|n| self.is_opaque(n)) {
                    return self.unevaluated(e, false);
                }
                if let [name] = segs.as_slice() {
                    self.unresolved(env, name, "identifier", self.lib.span(e));
                    return Missing::Reported;
                }
                format!("undeclared identifier '{}'", segs.join("::"))
            }
        };
        let span = self.lib.span(e);
        self.diag(Code::Undeclared, span, message);
        Missing::Reported
    }

    fn literal(&mut self, e: &SyntaxNode) -> &Literal {
        let known = self.literals.entry(std::ptr::from_ref(e.green()));
        known.or_insert_with(|| Literal::new(e))
    }

    /// Self-determined shape of an integral expression (LRM 11.6.1).
    pub(crate) fn shape(&mut self, env: &Env, e: &SyntaxNode) -> Shape {
        // What has no value in it is found when the value is computed.
        let watched = std::mem::replace(&mut self.watched, false);
        let shape = self.shape_of(env, e);
        self.watched = watched;
        shape
    }

    fn shape_of(&mut self, env: &Env, e: &SyntaxNode) -> Shape {
        use SyntaxKind::*;
        if let Some(t) = self.named_ty(env, e) {
            return match t.is_integral() {
                true => Shape {
                    width: t.width(),
                    signed: t.signed,
                },
                false => INT,
            };
        }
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
        match e.kind() {
            LiteralExpr => match self.literal(e) {
                Literal::Bits(v) | Literal::Fill(v) => Shape {
                    width: v.width(),
                    signed: v.is_signed(),
                },
                Literal::Str(s) => Shape {
                    width: (s.len().max(1) as u32).saturating_mul(8),
                    signed: false,
                },
                Literal::Real(_) | Literal::Unknown => INT,
            },
            NameExpr | MemberExpr => match self.expr_ty(env, e) {
                Some(t) if t.is_integral() => Shape {
                    width: t.width(),
                    signed: t.signed,
                },
                _ => INT,
            },
            // A postfix `i++` has the value before it (LRM 11.4.2), and an
            // assignment that of its target, once it is made (LRM 11.3.6).
            ParenExpr | IncDecExpr | AssignExpr => self.operand_shape(env, ast::first_expr(e)),
            MinTypMaxExpr => self.operand_shape(env, ast::nth_expr(e, 1)),
            UnaryExpr => match ast::operator(e) {
                Some(Plus | Minus | Tilde) => self.operand_shape(env, ast::first_expr(e)),
                _ => BIT,
            },
            BinaryExpr => {
                let op = ast::operator(e);
                if op.is_some_and(is_relation) {
                    return BIT;
                }
                let a = self.operand_shape(env, ast::first_expr(e));
                if matches!(op, Some(Shl | Shr | AShl | AShr | StarStar)) {
                    return a;
                }
                let b = self.operand_shape(env, ast::nth_expr(e, 1));
                Shape {
                    width: a.width.max(b.width),
                    signed: a.signed && b.signed,
                }
            }
            ConditionalExpr => match ast::operands(e) {
                [_, Some(b), Some(c)] => {
                    let (b, c) = (self.shape(env, &b), self.shape(env, &c));
                    Shape {
                        width: b.width.max(c.width),
                        signed: b.signed && c.signed,
                    }
                }
                _ => BIT,
            },
            InsideExpr => BIT,
            ConcatExpr => {
                let w =
                    ast::exprs(e).fold(0u32, |w, s| w.saturating_add(self.shape(env, &s).width));
                Shape {
                    width: if w > MAX_WIDTH { 1 } else { w.max(1) },
                    signed: false,
                }
            }
            ReplicationExpr => {
                let [n, inner] = ast::operands(e);
                let n = n
                    .and_then(|c| self.size(env, &c).as_i64())
                    .unwrap_or(1)
                    .clamp(0, i64::from(u32::MAX)) as u32;
                let w = n.saturating_mul(inner.map_or(0, |c| self.shape(env, &c).width));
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
                    ast::first_expr(e)
                        .and_then(|b| me.expr_ty(env, &b))
                        .map_or(1, |t| select_elem(&t).width())
                };
                if ast::has_token(e, Colon) {
                    let [_, l, r] = ast::operands(e);
                    let l = l.and_then(|x| self.size(env, &x).as_i64());
                    let r = r.and_then(|x| self.size(env, &x).as_i64());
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
                    let w = ast::nth_expr(e, 2)
                        .and_then(|x| self.size(env, &x).as_i64())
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
                let name = ast::first_text(e).unwrap_or_default();
                match name {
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
                    "$realtobits" => Shape {
                        width: 64,
                        signed: false,
                    },
                    "$shortrealtobits" => Shape {
                        width: 32,
                        signed: false,
                    },
                    // LRM 18.13.1, 18.13.2
                    "$urandom" | "$urandom_range" => Shape {
                        signed: false,
                        ..INT
                    },
                    _ => INT,
                }
            }
            StreamingExpr => Shape {
                width: self.stream_width(env, e).unwrap_or(1).max(1),
                signed: false,
            },
            CastExpr => match self.cast_target(env, e) {
                Some(CastTo::Ty(t)) => Shape {
                    width: t.width().max(1),
                    signed: t.signed,
                },
                Some(CastTo::Width(w)) => {
                    let s = self.operand_shape(env, ast::last_expr(e));
                    Shape {
                        width: w,
                        signed: s.signed,
                    }
                }
                Some(CastTo::Sign(signed)) => {
                    let s = self.operand_shape(env, ast::last_expr(e));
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

    fn operand_shape(&mut self, env: &Env, e: Option<SyntaxNode>) -> Shape {
        e.map_or(BIT, |e| self.shape(env, &e))
    }

    /// Evaluates an expression in its own (self-determined) context.
    pub(crate) fn eval_self(&mut self, env: &Env, e: &SyntaxNode) -> Value {
        if let Some((value, _)) = self.named_const(env, e) {
            return Rc::unwrap_or_clone(value);
        }
        if let Some(v) = self.eval_nonintegral(env, e) {
            return v;
        }
        let s = self.shape(env, e);
        Value::Logic(self.eval_at(env, e, s))
    }

    /// The constant that `e` names, but not one that is `item` or a `let`.
    fn named_const(&mut self, env: &Env, e: &SyntaxNode) -> Option<(Rc<Value>, Rc<Ty>)> {
        if !env.lets.is_empty() || !env.items.is_empty() {
            return None;
        }
        match self.lookup_expr(env, e)? {
            Sym::Const { value, ty } => Some((value, ty)),
            _ => None,
        }
    }

    /// The type of the constant or signal that `e` names, but not of one that
    /// is `item` or a `let`.
    fn named_ty(&mut self, env: &Env, e: &SyntaxNode) -> Option<Rc<Ty>> {
        if !env.lets.is_empty() || !env.items.is_empty() {
            return None;
        }
        match self.lookup_expr(env, e)? {
            Sym::Const { ty, .. } => Some(ty),
            Sym::Signal { ty, .. } => Some(ty),
            _ => None,
        }
    }

    /// The value of a count, a bound or a width. Both the shape and the value
    /// of the expression around it need it, so inside another one it is
    /// evaluated once.
    pub(crate) fn size(&mut self, env: &Env, x: &SyntaxNode) -> Value {
        let plain = matches!(x.kind(), SyntaxKind::LiteralExpr | SyntaxKind::NameExpr);
        if plain || !env.lets.is_empty() || !env.items.is_empty() {
            return self.eval_self(env, x);
        }
        let key = (x.clone(), self.watched);
        let known = self.sizes.as_ref().and_then(|s| s.get(&key));
        if let Some((_, v)) = known.filter(|(frames, _)| *frames == env.frames) {
            return v.clone();
        }
        let outermost = self.sizes.is_none();
        self.sizes.get_or_insert_with(HashMap::new);
        let v = self.eval_self(env, x);
        if outermost {
            self.sizes = None;
        } else if let Some(sizes) = &mut self.sizes {
            sizes.insert(key, (env.frames.clone(), v.clone()));
        }
        v
    }

    /// Evaluates an expression assigned to a value of type `ty`.
    pub(crate) fn eval_to(&mut self, env: &Env, e: &SyntaxNode, ty: &Ty) -> Value {
        if e.kind() == SyntaxKind::AssignPatternExpr {
            return self.eval_pattern(env, e, ty);
        }
        if e.kind() == SyntaxKind::TaggedExpr {
            return self.eval_tagged(env, e, ty);
        }
        if e.kind() == SyntaxKind::StreamingExpr && !ty.is_string() {
            // LRM 11.4.14.3: a wider target takes the stream from its left.
            let width = total_width(ty).max(1);
            let bits = self.eval_stream(env, e).and_then(|v| {
                let pad = width.saturating_sub(v.width());
                let from = i64::from(v.width()) + i64::from(pad) - i64::from(width);
                let v = match pad {
                    0 => v,
                    n => LogicVec::concat(&[v, LogicVec::zeros(n)])?,
                };
                Some(v.part_select(Some(from), width))
            });
            let bits = bits.unwrap_or_else(|| {
                self.no_value(env, e);
                LogicVec::xs(width)
            });
            return convert(unflatten(&bits, ty), ty);
        }
        if let Some(v) = self.eval_array_concat(env, e, ty) {
            return v;
        }
        let array = !ty.unpacked.is_empty();
        let inner = matches!(
            e.kind(),
            SyntaxKind::ParenExpr | SyntaxKind::ConditionalExpr
        );
        if inner && (array || takes_type(e, ty)) {
            match ast::exprs(e).collect::<Vec<_>>().as_slice() {
                [inner] => return self.eval_to(env, inner, ty),
                [c, a, b] => {
                    let c = self.eval_self(env, c);
                    return match truth(&c) {
                        Some(true) => self.eval_to(env, a, ty),
                        Some(false) => self.eval_to(env, b, ty),
                        None => {
                            let (a, b) = (self.eval_to(env, a, ty), self.eval_to(env, b, ty));
                            undecided(&c, a, b, ty)
                        }
                    };
                }
                _ => {}
            }
        }
        if !ty.unpacked.is_empty() || ty.is_real() || ty.is_string() || !ty.is_integral() {
            return convert(self.eval_self(env, e), ty);
        }
        if let Some(v) = self.eval_nonintegral(env, e) {
            return convert(v, ty);
        }
        let s = self.shape(env, e);
        let target = Shape {
            width: s.width.max(ty.width()),
            signed: s.signed,
        };
        let v = self.eval_at(env, e, target);
        Value::Logic(fit(&v, ty))
    }

    /// The value of `x` cast to `ty`. LRM 6.24.3: a cast to or from an
    /// unpacked array keeps the bits.
    fn eval_cast(&mut self, env: &Env, x: &SyntaxNode, ty: &Ty) -> Value {
        let array = !ty.unpacked.is_empty() || self.array_ty(env, x).is_some();
        if array && !takes_type(x, ty) {
            let bits = flatten(&self.eval_self(env, x));
            if let Some(bits) = bits.filter(|b| b.width() == total_width(ty)) {
                return convert(unflatten(&bits, ty), ty);
            }
        }
        self.eval_to(env, x, ty)
    }

    /// The value of an expression that is not integral, or of a string
    /// literal.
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
        if matches!(e.kind(), CallExpr | MemberExpr) {
            if let Some(m) = self.method_call(env, e) {
                return match has_bits(&m.ty()) {
                    true => None,
                    false => self.method_value(env, &m),
                };
            }
        }
        match e.kind() {
            LiteralExpr => match self.literal(e) {
                Literal::Str(s) => String::from_utf8(s.clone()).ok().map(Value::Str),
                Literal::Real(r) => Some(Value::Real(*r)),
                Literal::Bits(_) | Literal::Fill(_) | Literal::Unknown => None,
            },
            NameExpr | MemberExpr => match self.lookup_expr(env, e) {
                Some(Sym::Const { value, .. }) if !matches!(*value, Value::Logic(_)) => {
                    Some(Rc::unwrap_or_clone(value))
                }
                None if e.kind() == MemberExpr => {
                    let ty = self.array_ty(env, e)?;
                    Some(unflatten(&self.member_value(env, e)?, &ty))
                }
                _ => None,
            },
            SelectExpr => {
                let one = ast::exprs(e).count() == 2;
                if one && self.expr_ty(env, e).is_some_and(|t| is_vector(&t)) {
                    return None;
                }
                match self.const_elem(env, e)? {
                    Value::Logic(_) => None,
                    v => Some(v),
                }
            }
            ParenExpr | AssignExpr => self.eval_nonintegral(env, ast::first_expr(e).as_ref()?),
            IncDecExpr => match self.eval_nonintegral(env, ast::first_expr(e).as_ref()?)? {
                v if is_prefix(e) => step_value(&v, e),
                v => Some(v),
            },
            MinTypMaxExpr => self.eval_nonintegral(env, ast::nth_expr(e, 1).as_ref()?),
            UnaryExpr => {
                let op = ast::operator(e).filter(|op| matches!(op, Plus | Minus))?;
                let inner = ast::first_expr(e)?;
                match self.eval_nonintegral(env, &inner)? {
                    Value::Real(r) => Some(Value::Real(if op == Minus { -r } else { r })),
                    _ => None,
                }
            }
            SystemCallExpr => {
                let f = real_function(ast::first_token(e)?.text())?;
                let mut args = self.sys_args(e).into_iter();
                let mut next = || args.next().map(|a| self.eval_self(env, &a));
                Some(Value::Real(match f {
                    RealFunction::One(f) => f(real_of(next()?)?),
                    RealFunction::Two(f) => f(real_of(next()?)?, real_of(next()?)?),
                    RealFunction::Bits(f) => match next()? {
                        Value::Logic(v) => {
                            f(two_state(v).with_signed(false).resize(64).to_u64()?)
                        }
                        _ => return None,
                    },
                }))
            }
            CallExpr => {
                let (f, frames) = self.call_target(env, e)?;
                let ret = ast::child(&f, DataType).filter(may_be_nonintegral)?;
                let at = Env {
                    frames,
                    ..Env::default()
                };
                if !has_bits(&self.resolve_type(&at, &ret)) {
                    return self.call_function(env, e);
                }
                None
            }
            CastExpr => {
                let to = e.children().next()?;
                if !matches!(to.kind(), NameExpr | TypeRefExpr) && !may_be_nonintegral(&to) {
                    return None;
                }
                match self.cast_target(env, e)? {
                    CastTo::Ty(t) if !has_bits(&t) => {
                        Some(self.eval_cast(env, ast::last_expr(e).as_ref()?, &t))
                    }
                    _ => None,
                }
            }
            // LRM 6.16: with a string among its operands a concatenation is
            // a string.
            ConcatExpr if self.is_string(env, e) => {
                let mut text = String::new();
                for x in ast::exprs(e) {
                    match self.eval_to(env, &x, &string_ty()) {
                        Value::Str(s) => text.push_str(&s),
                        _ => return None,
                    }
                }
                Some(Value::Str(text))
            }
            ReplicationExpr if self.is_string(env, e) => {
                let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                let count = self.size(env, sub.first()?).as_i64()?;
                let Value::Str(s) = self.eval_to(env, sub.get(1)?, &string_ty()) else {
                    return None;
                };
                let count = usize::try_from(count).ok()?;
                let length = count.checked_mul(s.len())?;
                (length <= MAX_WIDTH as usize / 8).then(|| Value::Str(s.repeat(count)))
            }
            BinaryExpr => {
                let op = ast::operator(e).filter(|op| !is_relation(*op))?;
                let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                let (a, b) = (sub.first()?, sub.get(1)?);
                let (va, vb) = (self.eval_nonintegral(env, a), self.eval_nonintegral(env, b));
                if !matches!(va, Some(Value::Real(_))) && !matches!(vb, Some(Value::Real(_))) {
                    return None;
                }
                let x = va.unwrap_or_else(|| self.eval_self(env, a));
                let y = vb.unwrap_or_else(|| self.eval_self(env, b));
                real_op(op, real_of(x)?, real_of(y)?).map(Value::Real)
            }
            ConditionalExpr => {
                let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                let (a, b) = (sub.get(1)?, sub.get(2)?);
                if self.is_packed(env, a) && self.is_packed(env, b) {
                    return None;
                }
                // LRM 11.4.11: the result is real when either value is.
                let real = self.is_real(env, a) || self.is_real(env, b);
                let mut taken = e.clone();
                while matches!(taken.kind(), ConditionalExpr | ParenExpr) {
                    let sub: Vec<SyntaxNode> = ast::exprs(&taken).collect();
                    taken = match (sub.first()?, sub.get(1), sub.get(2)) {
                        (c, Some(a), Some(b)) => match truth(&self.eval_self(env, c)) {
                            Some(true) => a.clone(),
                            Some(false) => b.clone(),
                            None => return self.merged(env, a, b),
                        },
                        (inner, ..) => inner.clone(),
                    };
                }
                let value = self.eval_self(env, &taken);
                match real {
                    true => real_of(value).map(Value::Real),
                    false => Some(value),
                }
            }
            _ => None,
        }
    }

    /// LRM 11.4.11: what a conditional operator with an unknown condition
    /// gives for real and string values: the one that both are, or the
    /// default of the type.
    fn merged(&mut self, env: &Env, a: &SyntaxNode, b: &SyntaxNode) -> Option<Value> {
        let default = match (self.is_real(env, a), self.is_real(env, b)) {
            (false, false) if self.is_string(env, a) || self.is_string(env, b) => {
                Value::Str(String::new())
            }
            (false, false) => return None,
            _ => Value::Real(0.0),
        };
        let (a, b) = (self.eval_self(env, a), self.eval_self(env, b));
        let same = relate(SyntaxKind::EqEq, a.clone(), b)?.to_bool() == Some(true);
        Some(if same { a } else { default })
    }

    fn is_real(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        use SyntaxKind::*;
        if let Some(t) = self.named_ty(env, e) {
            return t.unpacked.is_empty() && t.is_real();
        }
        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
        let operands = match (e.kind(), ast::operator(e)) {
            (LiteralExpr, _) => {
                return ast::first_token(e)
                    .is_some_and(|t| matches!(t.kind(), RealLiteral | TimeLiteral))
            }
            (SystemCallExpr, _) => {
                return ast::first_token(e).is_some_and(|t| real_function(t.text()).is_some())
            }
            (UnaryExpr, Some(Plus | Minus)) | (ParenExpr | MinTypMaxExpr, _) => &sub[..],
            (BinaryExpr, Some(op)) if !is_relation(op) => &sub[..],
            (ConditionalExpr, _) => sub.get(1..).unwrap_or_default(),
            (UnaryExpr | BinaryExpr, _) => &[],
            _ => {
                return self
                    .expr_ty(env, e)
                    .is_some_and(|t| t.unpacked.is_empty() && t.is_real())
            }
        };
        operands.iter().any(|x| self.is_real(env, x))
    }

    /// Whether an expression has the type `string`. A string literal is a
    /// packed value (LRM 5.9).
    pub(crate) fn is_string(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        use SyntaxKind::*;
        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
        let operands = match e.kind() {
            LiteralExpr | UnaryExpr | BinaryExpr => &[],
            ParenExpr | ConcatExpr => &sub[..],
            ConditionalExpr | ReplicationExpr => sub.get(1..).unwrap_or_default(),
            _ => {
                return self
                    .expr_ty(env, e)
                    .is_some_and(|t| t.unpacked.is_empty() && t.is_string())
            }
        };
        operands.iter().any(|x| self.is_string(env, x))
    }

    /// Whether an expression is a real number or a string, or an array of
    /// them.
    pub(crate) fn is_nonintegral(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        self.is_real(env, e)
            || self.is_string(env, e)
            || self
                .expr_ty(env, e)
                .is_some_and(|t| !t.unpacked.is_empty() && !t.is_integral())
    }

    fn is_packed(&mut self, env: &Env, e: &SyntaxNode) -> bool {
        let array = |t: Ty| !t.unpacked.is_empty();
        !self.is_real(env, e) && !self.is_string(env, e) && !self.expr_ty(env, e).is_some_and(array)
    }

    /// A comparison or logical operation with an operand that is real, a
    /// string or an unpacked array (LRM 11.2.2, 11.3.1, 6.16).
    fn eval_relation(
        &mut self,
        env: &Env,
        op: SyntaxKind,
        a: &SyntaxNode,
        b: &SyntaxNode,
    ) -> Option<LogicVec> {
        let (va, vb) = (self.eval_nonintegral(env, a), self.eval_nonintegral(env, b));
        let packed = |v: &Option<Value>| matches!(v, None | Some(Value::Str(_)));
        if packed(&va) && packed(&vb) && !self.is_string(env, a) && !self.is_string(env, b) {
            return None;
        }
        let va = va.unwrap_or_else(|| self.eval_self(env, a));
        let vb = vb.unwrap_or_else(|| self.eval_self(env, b));
        relate(op, va, vb)
    }

    /// Whether a real or string value matches an item of a set.
    fn matches_item(&mut self, env: &Env, value: &Value, item: &SyntaxNode) -> Option<bool> {
        fn any(value: &Value, op: SyntaxKind, item: Value) -> Option<bool> {
            match item {
                Value::Array(items) => {
                    let hits = items.into_iter().map(|x| any(value, op, x));
                    hits.fold(Some(false), or3)
                }
                item => relate(op, value.clone(), item)?.to_bool(),
            }
        }
        let mut side = |op, x: Option<&SyntaxNode>| {
            let x = x?;
            if is_dollar(x) {
                return Some(true);
            }
            any(value, op, self.eval_self(env, x))
        };
        if item.kind() != SyntaxKind::RangeExpr {
            return side(SyntaxKind::EqEq, Some(item));
        }
        let bounds: Vec<SyntaxNode> = ast::exprs(item).collect();
        let low = side(SyntaxKind::Ge, bounds.first());
        and3(low, side(SyntaxKind::Le, bounds.get(1)))
    }

    /// The bits in a slice of a streaming concatenation (LRM 11.4.14.2).
    pub(crate) fn slice_size(&mut self, env: &Env, size: Option<&SyntaxNode>) -> Option<u32> {
        let Some(s) = size else { return Some(1) };
        let size = match self.lookup_expr(env, s) {
            Some(Sym::Type(t)) => t.width(),
            _ if s.kind() == SyntaxKind::DataType => self.resolve_type(env, s).width(),
            _ => {
                self.needs_constant(env, s);
                u32::try_from(self.try_const(env, s)?.as_i64()?).ok()?
            }
        };
        Some(size).filter(|s| *s > 0)
    }

    /// The bits of a streaming concatenation (LRM 11.4.14).
    fn eval_stream(&mut self, env: &Env, e: &SyntaxNode) -> Option<LogicVec> {
        let (items, size) = stream_parts(e)?;
        let mut parts = Vec::new();
        for x in &items {
            if x.kind() == SyntaxKind::StreamingExpr {
                parts.push(self.eval_stream(env, x)?);
                continue;
            }
            match self.eval_self(env, x) {
                Value::Str(s) if s.is_empty() => {}
                Value::Str(s) => parts.push(string_bits(&s)),
                v => parts.push(flatten(&v)?),
            }
        }
        let all = LogicVec::concat(&parts)?;
        if ast::has_token(e, SyntaxKind::Shr) {
            return Some(all);
        }
        let size = self.slice_size(env, size.as_ref())?;
        let total = all.width();
        let mut out = LogicVec::zeros(total);
        for i in 0..total {
            out.set(streamed(i, size, total), all.get(i));
        }
        Some(out)
    }

    /// Evaluates an integral expression at `shape`: the context width and
    /// the expression's signedness.
    pub(crate) fn eval_at(&mut self, env: &Env, e: &SyntaxNode, shape: Shape) -> LogicVec {
        self.value_at(env, e, shape).unwrap_or_else(|| {
            self.no_value(env, e);
            LogicVec::xs(shape.width.max(1))
        })
    }

    fn value_at(&mut self, env: &Env, e: &SyntaxNode, shape: Shape) -> Option<LogicVec> {
        match crate::scope::item_use(env, e) {
            Some(ItemUse::Elem(a)) => {
                let bits = a.value.map(|v| to_shape(&v, shape));
                return Some(bits.unwrap_or_else(|| LogicVec::xs(shape.width.max(1))));
            }
            Some(ItemUse::Index(k)) => {
                return Some(to_shape(&LogicVec::from_i64(32, k, true), shape))
            }
            None => {}
        }
        if let Some((x, at, ty)) = self.let_expansion(env, e) {
            return match ty {
                Some(t) => match self.eval_to(&at, &x, &t) {
                    Value::Logic(v) => Some(v.with_signed(t.signed).resize(shape.width)),
                    _ => None,
                },
                None => Some(self.eval_at(&at, &x, shape)),
            };
        }
        use SyntaxKind::*;
        if matches!(e.kind(), CallExpr | MemberExpr) {
            if let Some(m) = self.method_call(env, e) {
                return match self.method_value(env, &m) {
                    Some(Value::Logic(v)) => Some(to_shape(&v, shape)),
                    _ => None,
                };
            }
        }
        Some(match e.kind() {
            LiteralExpr => match self.literal(e) {
                Literal::Bits(v) => to_shape(v, shape),
                Literal::Fill(v) => {
                    let v = v.clone().with_signed(true).resize(shape.width);
                    v.with_signed(shape.signed)
                }
                Literal::Str(s) => to_shape(&byte_bits(s), shape),
                Literal::Real(_) | Literal::Unknown => return None,
            },
            NameExpr | MemberExpr => match self.lookup_expr(env, e) {
                Some(Sym::Const { value, .. }) => match &*value {
                    Value::Logic(v) => to_shape(v, shape),
                    Value::Real(r) => real_bits(*r, shape),
                    Value::Str(s) => to_shape(&string_bits(s), shape),
                    Value::Array(_) => return None,
                },
                _ => {
                    if e.kind() == MemberExpr {
                        if let Some(v) = self.member_value(env, e) {
                            return Some(to_shape(&v, shape));
                        }
                    }
                    return None;
                }
            },
            IncDecExpr if is_prefix(e) => {
                let s = &ast::first_expr(e)?;
                let own = self.shape(env, s);
                let v = self.eval_at(env, s, own);
                to_shape(&stepped(&v, e), shape)
            }
            ParenExpr | IncDecExpr | AssignExpr => self.eval_at(env, &ast::first_expr(e)?, shape),
            UnaryExpr => {
                let a = &ast::first_expr(e)?;
                match ast::operator(e)? {
                    Plus => self.eval_at(env, a, shape),
                    Minus => self.eval_at(env, a, shape).neg(),
                    Tilde => self.eval_at(env, a, shape).not(),
                    op => {
                        let v = match (op == Bang).then(|| self.eval_nonintegral(env, a)) {
                            Some(Some(v)) => bool_vec(truth(&v)),
                            _ => {
                                let s = self.shape(env, a);
                                self.eval_at(env, a, s)
                            }
                        };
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
                }
            }
            BinaryExpr => match self.type_compare(env, e) {
                Some(same) => to_shape(&LogicVec::from_u64(1, u64::from(same), false), shape),
                None => self.eval_binary(env, e, shape),
            },
            ConditionalExpr => {
                let [Some(c), Some(a), Some(b)] = &ast::operands(e) else {
                    return None;
                };
                let cond = match self.eval_self(env, c) {
                    Value::Logic(v) => v,
                    v => bool_vec(truth(&v)),
                };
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
                let parts: Vec<LogicVec> = ast::exprs(e)
                    .filter_map(|s| {
                        let sh = self.shape(env, &s);
                        (sh.width > 0).then(|| self.eval_at(env, &s, sh))
                    })
                    .collect();
                to_shape(&LogicVec::concat(&parts)?, shape)
            }
            ReplicationExpr => {
                let [Some(n), Some(inner)] = &ast::operands(e) else {
                    return None;
                };
                let count = self.size(env, n);
                if self.watched && self.missing.is_none() && self.bad_count(e, &count) {
                    self.missing = Some(Missing::Reported);
                }
                let s = self.shape(env, inner);
                let v = self.eval_at(env, inner, s);
                to_shape(&v.replicate(u32::try_from(count.as_i64()?).ok()?)?, shape)
            }
            SelectExpr => {
                let value = match self.const_elem(env, e) {
                    Some(Value::Logic(v)) => Some(v),
                    Some(_) => None,
                    None => self.eval_select(env, e),
                };
                to_shape(&value?, shape)
            }
            CallExpr => match self.call_function(env, e) {
                Some(Value::Logic(v)) => to_shape(&v, shape),
                Some(Value::Real(r)) => real_bits(r, shape),
                _ => return None,
            },
            SystemCallExpr => to_shape(&self.system_call(env, e)?, shape),
            StreamingExpr => to_shape(&self.eval_stream(env, e)?, shape),
            CastExpr => match self.cast_target(env, e)? {
                CastTo::Ty(t) => match self.eval_cast(env, &ast::last_expr(e)?, &t) {
                    Value::Logic(v) => to_shape(&v, shape),
                    _ => return None,
                },
                CastTo::Width(w) => {
                    let inner = &ast::last_expr(e)?;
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
                CastTo::Sign(signed) => {
                    let inner = &ast::last_expr(e)?;
                    let s = self.shape(env, inner);
                    let v = self.eval_at(env, inner, s).with_signed(signed);
                    to_shape(&v, shape)
                }
            },
            InsideExpr => {
                let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                let (a, set) = sub.split_first()?;
                let bounds = |x: &SyntaxNode| match x.kind() {
                    RangeExpr => ast::exprs(x).collect(),
                    _ => vec![x.clone()],
                };
                let mut operands = sub.iter().flat_map(bounds);
                if operands.any(|x| self.is_nonintegral(env, &x)) {
                    let value = self.eval_self(env, a);
                    let hits = set.iter().map(|item| self.matches_item(env, &value, item));
                    return Some(to_shape(&bool_vec(hits.fold(Some(false), or3)), shape));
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
            MinTypMaxExpr => self.eval_at(env, &ast::nth_expr(e, 1)?, shape),
            _ => return None,
        })
    }

    /// The width and signedness at which a value is compared with the items of
    /// a set or a `case`: the widest, signed when all are (LRM 11.4.13, 12.5).
    pub(crate) fn common_shape(&mut self, env: &Env, operands: &[SyntaxNode]) -> Shape {
        let mut common: Option<Shape> = None;
        for x in operands {
            let parts = match x.kind() {
                SyntaxKind::RangeExpr => ast::exprs(x).collect(),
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
            let values = match self.set_elements(env, item) {
                Some(elements) => elements.iter().map(|v| to_shape(v, common)).collect(),
                None => vec![self.eval_at(env, item, common)],
            };
            let hits = values.iter().map(|v| value.wildcard_eq(v).to_bool());
            return hits.fold(Some(false), or3);
        }
        let bounds: Vec<SyntaxNode> = ast::exprs(item).collect();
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

    /// LRM 11.4.13: the elements that an unpacked array in a set stands for,
    /// at every depth.
    fn set_elements(&mut self, env: &Env, item: &SyntaxNode) -> Option<Vec<LogicVec>> {
        let ty = self.expr_ty(env, item).filter(|t| !t.unpacked.is_empty())?;
        let all = flatten(&self.eval_self(env, item))?;
        let width = ty.width().max(1);
        let lsbs = (0..all.width() / width).rev();
        Some(
            lsbs.map(|k| all.part_select(Some(i64::from(k) * i64::from(width)), width))
                .map(|v| v.with_signed(ty.signed))
                .collect(),
        )
    }

    /// The selector of a `case` with these labels, as `case_hit` compares it.
    pub(crate) fn case_selector(
        &mut self,
        env: &Env,
        sel: &SyntaxNode,
        labels: impl Iterator<Item = SyntaxNode>,
    ) -> Selector {
        if sel.kind() == SyntaxKind::TypeRefExpr {
            return Selector::Type(self.type_ref_ty(env, sel));
        }
        if self.is_real(env, sel) || self.is_string(env, sel) {
            return Selector::Value(self.eval_self(env, sel));
        }
        let operands: Vec<SyntaxNode> = [sel.clone()].into_iter().chain(labels).collect();
        let common = self.common_shape(env, &operands);
        Selector::Bits(self.eval_at(env, sel, common), common)
    }

    pub(crate) fn case_hit(
        &mut self,
        env: &Env,
        selector: &Selector,
        label: &SyntaxNode,
        kind: CaseKind,
    ) -> bool {
        match selector {
            // LRM 6.23
            Selector::Type(t) => {
                label.kind() == SyntaxKind::TypeRefExpr
                    && types_match(t, &self.type_ref_ty(env, label))
            }
            Selector::Value(v) => values_match(v, &self.eval_self(env, label)),
            Selector::Bits(v, common) => self.label_matches(env, v, label, kind, *common),
        }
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

    fn eval_binary(&mut self, env: &Env, e: &SyntaxNode, shape: Shape) -> LogicVec {
        use SyntaxKind::*;
        let ([Some(a), Some(b)], Some(op)) = (&ast::operands(e), ast::operator(e)) else {
            return LogicVec::xs(shape.width.max(1));
        };
        if is_relation(op) {
            if let Some(r) = self.eval_relation(env, op, a, b) {
                return to_shape(&r, shape);
            }
        }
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
                let va = self.eval_at(env, a, sa);
                match (op, va.to_bool()) {
                    (AmpAmp, Some(false)) => return to_shape(&bool_vec(Some(false)), shape),
                    (PipePipe, Some(true)) | (Arrow, Some(false)) => {
                        return to_shape(&bool_vec(Some(true)), shape)
                    }
                    _ => {}
                }
                let vb = self.eval_at(env, b, sb);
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

    fn eval_select(&mut self, env: &Env, e: &SyntaxNode) -> Option<LogicVec> {
        use SyntaxKind::*;
        let [base, first, second] = ast::operands(e);
        let base = &base?;
        let ty = self.expr_ty(env, base);
        if ty.as_ref().is_some_and(|t| !t.unpacked.is_empty()) {
            return None;
        }
        if ty.as_ref().is_some_and(Ty::is_string) {
            let Value::Str(s) = self.eval_self(env, base) else {
                return None;
            };
            let at = self.eval_self(env, &first?).as_i64()?;
            return Some(char_bits(&s, at));
        }
        let bs = self.shape(env, base);
        let bv = self.eval_at(env, base, bs);
        let (msb, lsb) = ty
            .as_ref()
            .map_or((i64::from(bv.width()) - 1, 0), |t| t.msb_lsb());
        // LRM 11.5.1: bits that do not exist are x, or 0 in a 2-state value.
        let four_state = ty.as_ref().is_none_or(|t| t.four_state);
        let bits = |me: &mut Self, at: Option<i64>, width: u32| {
            let size = i64::from(bv.width());
            if let Some(low) = at {
                let end = low.saturating_add(width.into());
                if low < 0 || end > size {
                    me.reads_outside(env, e, (msb, lsb), low < size && end > 0);
                }
            }
            let v = bv.part_select(at, width);
            Some(if four_state { v } else { two_state(v) })
        };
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
            let l = self.size(env, &first?).as_i64()?;
            let r = self.size(env, &second?).as_i64()?;
            let w = width(i64::from(dim_size((l, r))))?;
            let lo = offset(l)
                .zip(offset(r))
                .and_then(|(a, b)| a.min(b).checked_mul(elem));
            return bits(self, lo, w);
        }
        if ast::has_token(e, PlusColon) || ast::has_token(e, MinusColon) {
            let start = self.eval_self(env, &first?).as_i64();
            let w = self.size(env, &second?).as_i64()?;
            let up = ast::has_token(e, PlusColon);
            let lo = start.and_then(|s| {
                let (first, last) = if up {
                    (s, s.checked_add(w)?.checked_sub(1)?)
                } else {
                    (s.checked_sub(w)?.checked_add(1)?, s)
                };
                offset(first)?.min(offset(last)?).checked_mul(elem)
            });
            let w = width(w)?;
            return bits(self, lo, w);
        }
        let i = self
            .eval_self(env, &first?)
            .as_i64()
            .and_then(|i| offset(i)?.checked_mul(elem));
        bits(self, i, u32::try_from(elem).ok()?)
    }

    /// Reports a select outside a constant where its value is needed.
    fn reads_outside(&mut self, env: &Env, e: &SyntaxNode, range: (i64, i64), partly: bool) {
        if self.watched && self.reads.is_empty() {
            self.outside_select(env, e, range, partly);
        }
    }

    /// What a select takes from a constant unpacked array: an element, or an
    /// array of several.
    fn const_elem(&mut self, env: &Env, e: &SyntaxNode) -> Option<Value> {
        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
        let array = self.const_array(env, sub.first()?)?;
        let first = self.eval_self(env, sub.get(1)?).as_i64();
        let Some(second) = sub.get(2) else {
            let found = first.and_then(|i| place_in(array.range, i));
            if first.is_some() && found.is_none() {
                self.reads_outside(env, e, array.range, false);
            }
            let item = found.and_then(|k| array.items()?.get(k)).cloned();
            return Some(item.unwrap_or_else(|| unset(&array.elem)));
        };
        let second = self.size(env, second).as_i64()?;
        let (a, b) = slice_run(array.range, e, first?, second)?;
        let (Some(items), Some(size)) = (array.items(), b.checked_sub(a)) else {
            return None;
        };
        if size >= i64::from(MAX_ELEMENTS) {
            return None;
        }
        let count = items.len() as i64;
        if a < 0 || b >= count {
            self.reads_outside(env, e, array.range, a < count && b >= 0);
        }
        let outside = unset(&array.elem);
        let item = |k: i64| usize::try_from(k).ok().and_then(|k| items.get(k));
        Some(Value::Array(
            (a..=b)
                .map(|k| item(k).unwrap_or(&outside).clone())
                .collect(),
        ))
    }

    /// The constant unpacked array that `e` is.
    fn const_array(&mut self, env: &Env, e: &SyntaxNode) -> Option<ConstArray> {
        use SyntaxKind::*;
        let (root, path, ty) = match e.kind() {
            ParenExpr => return self.const_array(env, ast::first_expr(e).as_ref()?),
            NameExpr if env.lets.is_empty() && env.items.is_empty() => {
                let (value, ty) = self.named_const(env, e)?;
                if ty.unpacked.is_empty() {
                    return None;
                }
                (value, Vec::new(), Ty::clone(&ty))
            }
            SelectExpr if ast::exprs(e).count() == 2 => {
                let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                let mut array = self.const_array(env, sub.first()?)?;
                if array.elem.unpacked.is_empty() {
                    return None;
                }
                let index = self.eval_self(env, sub.get(1)?).as_i64();
                match index.and_then(|i| place_in(array.range, i)) {
                    Some(k) => array.path.push(k),
                    None => {
                        if index.is_some() {
                            self.reads_outside(env, e, array.range, false);
                        }
                        array.root = Rc::new(unset(&array.elem));
                        array.path.clear();
                    }
                }
                (array.root, array.path, array.elem)
            }
            _ => match self.eval_nonintegral(env, e)? {
                v @ Value::Array(_) => (Rc::new(v), Vec::new(), self.array_ty(env, e)?),
                _ => return None,
            },
        };
        Some(ConstArray {
            root,
            path,
            range: *ty.unpacked.first()?,
            elem: select_elem(&ty),
        })
    }

    /// The items of an assignment pattern, with a replication `'{n{...}}`
    /// expanded into positional items.
    pub(crate) fn pattern_items(&mut self, env: &Env, e: &SyntaxNode, ty: &Ty) -> PatternItems {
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
                .clamp(0, i64::from(MAX_ELEMENTS) << 4) as usize;
            let inner: Vec<SyntaxNode> = ast::exprs(&direct[1]).collect();
            for _ in 0..n {
                items.positional.extend(inner.iter().cloned());
            }
            return items;
        }
        for c in direct {
            match c.kind() {
                PatternItem => {
                    let Some(v) = ast::last_expr(&c) else {
                        continue;
                    };
                    if ast::has_token(&c, KwDefault) {
                        items.rest.default = Some(v);
                        continue;
                    }
                    let Some(k) = c.children().next().filter(|k| *k != v) else {
                        continue;
                    };
                    match self.key_type(env, &k, ty) {
                        Some(t) => items.rest.typed.push((t, v)),
                        None => items.keyed.push((k, v)),
                    }
                }
                k if ast::is_expr(k) => items.positional.push(c),
                _ => {}
            }
        }
        items
    }

    /// Whether the constant of type `ty` that `e` gives is kept; reports one
    /// that is not.
    fn can_hold(&mut self, e: &SyntaxNode, ty: &Ty) -> bool {
        let holds = ty.holds_constant();
        if !holds {
            let most = crate::ty::MAX_ELEMENTS;
            let message = format!("constant array has more than {most} elements");
            self.once(Code::ElabLimit, e, message);
        }
        holds
    }

    /// The type that a key in a pattern of type `ty` names. A member of a
    /// structure hides a type of the same name.
    fn key_type(&mut self, env: &Env, key: &SyntaxNode, ty: &Ty) -> Option<Ty> {
        if key.kind() == SyntaxKind::DataType {
            return Some(self.resolve_type(env, key));
        }
        let member = is_structure(ty) && member_key(ty, key).is_some();
        (!member).then(|| self.named_type(env, key)).flatten()
    }

    /// Value of an assignment pattern `'{...}` assigned to type `ty`
    /// (LRM 10.9): positional items, `key: value` items keyed by member
    /// name or index, a `default:` item, or a replication `'{n{...}}`.
    pub(crate) fn eval_pattern(&mut self, env: &Env, e: &SyntaxNode, ty: &Ty) -> Value {
        let items = self.pattern_items(env, e, ty);
        let PatternItems {
            positional,
            keyed,
            rest,
        } = &items;
        if !ty.unpacked.is_empty() {
            let elem = select_elem(ty);
            let dim = ty.unpacked[0];
            if !self.can_hold(e, ty) {
                return Value::Array(Vec::new());
            }
            let n = dim_size(dim) as usize;
            let mut slots: Vec<Option<Value>> = vec![None; n];
            for (k, x) in positional.iter().enumerate().take(n) {
                slots[k] = Some(self.eval_to(env, x, &elem));
            }
            for (k, x) in keyed {
                let Some(i) = self.eval_self(env, k).as_i64() else {
                    continue;
                };
                let v = self.eval_to(env, x, &elem);
                if let Some(slot) = place(dim, i).and_then(|o| slots.get_mut(o)) {
                    *slot = Some(v);
                }
            }
            if rest.is_empty() && slots.iter().any(Option::is_none) {
                self.no_value(env, e);
            }
            let fill = self.eval_rest(env, rest, &elem);
            return Value::Array(
                slots
                    .into_iter()
                    .map(|s| s.unwrap_or_else(|| fill.clone()))
                    .collect(),
            );
        }
        let width = ty.width().max(1);
        let mut out = LogicVec::xs(width);
        if is_structure(ty) {
            let by_name = items.by_member(ty);
            for (k, m) in ty.members.iter().enumerate() {
                let value = match by_name[k].or(positional.get(k)) {
                    Some(x) => self.eval_to(env, x, &m.ty),
                    None if ty.base == Base::Union => continue,
                    None => {
                        if rest.is_empty() {
                            self.no_value(env, e);
                        }
                        self.eval_rest(env, rest, &m.ty)
                    }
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
            for (k, x) in keyed {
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
                let value = match src {
                    Some(x) => self.eval_to(env, &x, &elem),
                    None => {
                        if rest.is_empty() {
                            self.no_value(env, e);
                        }
                        self.eval_rest(env, rest, &elem)
                    }
                };
                if let Value::Logic(bits) = value {
                    put_bits(&mut out, (n - 1 - k) * ew, &bits);
                }
            }
        }
        Value::Logic(fit(&out, ty))
    }

    /// The value of type `ty` that a pattern gives an element or member it
    /// does not name. LRM 10.9.1, 10.9.2: a type key and `default:` reach
    /// into structures and arrays that they do not match as a whole.
    pub(crate) fn eval_rest(&mut self, env: &Env, rest: &Rest, ty: &Ty) -> Value {
        if let Some(x) = self.rest_item(env, rest, ty) {
            return self.eval_to(env, &x, ty);
        }
        if !is_aggregate(ty) {
            return unset(ty);
        }
        let elem = select_elem(ty);
        if let Some(&dim) = ty.unpacked.first() {
            let one = self.eval_rest(env, rest, &elem);
            let n = (dim_size(dim) as usize).min(1 << 16);
            return Value::Array(vec![one; n]);
        }
        let mut out = LogicVec::xs(ty.width().max(1));
        if let Some(&dim) = ty.packed.first() {
            if let Some(bits) = flatten(&self.eval_rest(env, rest, &elem)) {
                for k in 0..dim_size(dim) {
                    put_bits(&mut out, k.saturating_mul(bits.width()), &bits);
                }
            }
        } else {
            for m in ty.members.iter() {
                if let Some(bits) = flatten(&self.eval_rest(env, rest, &m.ty)) {
                    put_bits(&mut out, m.offset, &bits);
                }
            }
        }
        Value::Logic(fit(&out, ty))
    }

    /// The value that a type key or `default:` gives a whole `ty`.
    pub(crate) fn rest_item(&mut self, env: &Env, rest: &Rest, ty: &Ty) -> Option<SyntaxNode> {
        if let Some((_, x)) = rest.typed.iter().rev().find(|(t, _)| types_match(t, ty)) {
            return Some(x.clone());
        }
        let d = rest.default.as_ref()?;
        let whole = !is_aggregate(ty) || self.expr_ty(env, d).is_some_and(|t| same_type(&t, ty));
        whole.then(|| d.clone())
    }

    fn member_value(&mut self, env: &Env, e: &SyntaxNode) -> Option<LogicVec> {
        let base = ast::first_expr(e)?;
        let ty = self.expr_ty(env, &base)?;
        let name = ast::name_of(e)?;
        let m = ty.members.iter().find(|m| m.name == name)?.clone();
        if !m.ty.is_integral() {
            return None;
        }
        let bs = self.shape(env, &base);
        let v = self.eval_at(env, &base, bs);
        let bits = v.part_select(Some(i64::from(m.offset)), total_width(&m.ty));
        Some(match m.ty.four_state {
            true => bits,
            false => two_state(bits),
        })
    }

    /// A let that a block declares, or a function or task it imports.
    fn local_subroutine(&mut self, env: &Env, name: &str) -> Option<Sym> {
        env.locals.iter().rev().find_map(|f| {
            let mut packages = f.wildcard.iter();
            let found = f.names.get(name).cloned();
            let found = found.or_else(|| packages.find_map(|p| self.package_sym(p, name)));
            found.filter(|s| matches!(s, Sym::Func { .. } | Sym::Task { .. }))
        })
    }

    /// Looks up a function, task or let in the scopes around it. In its own
    /// body the name of a function is also the variable with its result.
    pub(crate) fn declared_subroutine(&mut self, env: &Env, name: &SyntaxNode) -> Option<Sym> {
        let mut path = ast::segments(name);
        if let (Some(n), None) = (path.next(), path.next()) {
            if let Some(s) = self.local_subroutine(env, n) {
                return Some(s);
            }
        }
        let outside = Env {
            frames: env.frames.clone(),
            ..Env::default()
        };
        self.lookup_expr(&outside, name)
    }

    /// Looks up the name of a called function or task.
    pub(crate) fn lookup_subroutine(&mut self, env: &Env, name: &SyntaxNode) -> Option<Sym> {
        self.declared_subroutine(env, name).or_else(|| {
            let mut path = ast::segments(name);
            // A constant function calls nothing above its own module.
            match (path.next(), path.next()) {
                (Some(n), None) if self.reads.is_empty() => self.subroutine_above(n),
                _ => None,
            }
        })
    }

    /// Whether `e` is the plain name of a signal or constant, whose members
    /// are not in an instance.
    fn is_object(&self, env: &Env, e: &SyntaxNode) -> bool {
        let name = match e.kind() {
            SyntaxKind::NameExpr => ast::segments(e).next(),
            _ => None,
        };
        let Some(name) = name else { return false };
        let frames = env.frames.iter().rev().map(|f| &self.frames[*f]);
        let mut scopes = env.locals.iter().rev().chain(frames);
        let found = scopes.find_map(|f| f.names.get(name));
        matches!(found, Some(Sym::Signal { .. } | Sym::Const { .. }))
    }

    /// Looks up a name, plain or package-scoped, or the constant or type
    /// that `b.W` names in an interface or another instance.
    pub(crate) fn lookup_expr(&mut self, env: &Env, e: &SyntaxNode) -> Option<Sym> {
        if e.kind() == SyntaxKind::MemberExpr {
            let base = ast::first_expr(e)?;
            if self.is_object(env, &base) {
                return None;
            }
            let Res::Instance(id, modport) = self.resolve(env, &base)? else {
                return None;
            };
            return self.member_const(id, modport.as_deref(), &ast::name_of(e)?);
        }
        if e.kind() != SyntaxKind::NameExpr {
            return None;
        }
        let mut segs = ast::segments(e);
        match (segs.next(), segs.next(), segs.next()) {
            (Some(name), None, _) => self.lookup(env, name),
            (Some(pkg), Some(name), None) => self.package_sym(pkg, name),
            _ => None,
        }
    }

    fn resolved_ty(&mut self, env: &Env, e: &SyntaxNode) -> Option<Ty> {
        match self.resolve(env, e)? {
            Res::Signal { ty, .. } => Some(Rc::unwrap_or_clone(ty)),
            Res::Const(Some((_, ty))) => Some(Ty::clone(&ty)),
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
        if let Some((x, at)) = self.port_expr(env, e) {
            return self.port_expr_ty(&at, &x);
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
                Some(Sym::Signal { ty, .. }) => Some(Rc::unwrap_or_clone(ty)),
                Some(_) => None,
                None => self.resolved_ty(env, e),
            },
            SyntaxKind::MemberExpr => {
                let base = ast::first_expr(e)?;
                let name = ast::name_of(e)?;
                if let Some(t) = self.expr_ty(env, &base) {
                    return t
                        .members
                        .iter()
                        .find(|m| m.name == name)
                        .map(|m| m.ty.clone());
                }
                self.resolved_ty(env, e)
            }
            SyntaxKind::SelectExpr => {
                let base = ast::first_expr(e)?;
                let t = self.expr_ty(env, &base)?;
                let part = ast::has_token(e, SyntaxKind::Colon)
                    || ast::has_token(e, SyntaxKind::PlusColon)
                    || ast::has_token(e, SyntaxKind::MinusColon);
                if !part {
                    return Some(select_elem(&t));
                }
                let range = self.slice_range(env, e, &t)?;
                Some(slice_ty(&t, range))
            }
            // LRM 11.3.6
            SyntaxKind::AssignExpr => self.expr_ty(env, ast::first_expr(e).as_ref()?),
            SyntaxKind::ParenExpr => {
                let inner = ast::first_expr(e)?;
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

    /// The dimension that a part-select or slice of a `t` leaves. One with a
    /// start that is not constant counts from 0.
    fn slice_range(&mut self, env: &Env, e: &SyntaxNode, t: &Ty) -> Option<(i64, i64)> {
        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
        let second = self.size(env, sub.get(2)?).as_i64()?;
        if ast::has_token(e, SyntaxKind::Colon) {
            return Some((self.size(env, sub.get(1)?).as_i64()?, second));
        }
        let last = second.checked_sub(1).filter(|n| *n >= 0)?;
        let first = self.try_const(env, sub.get(1)?).and_then(|v| v.as_i64());
        let (low, high) = match first {
            Some(i) if ast::has_token(e, SyntaxKind::PlusColon) => (i, i.checked_add(last)?),
            Some(i) => (i.checked_sub(last)?, i),
            None => (0, last),
        };
        let (l, r) = t.unpacked.first().copied().unwrap_or_else(|| t.msb_lsb());
        Some(if l < r { (low, high) } else { (high, low) })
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
            SyntaxKind::NameExpr | SyntaxKind::MemberExpr => match self.lookup_expr(env, a) {
                Some(Sym::Type(t)) => Some(Rc::unwrap_or_clone(t)),
                Some(Sym::Const { ty, .. }) => Some(Ty::clone(&ty)),
                Some(Sym::Signal { ty, .. }) => Some(Rc::unwrap_or_clone(ty)),
                _ => {
                    let ty = self.expr_ty(env, a);
                    if ty.is_none() {
                        self.no_value(env, a);
                    }
                    ty
                }
            },
            SyntaxKind::SelectExpr if self.named_type(env, a).is_some() => self.named_type(env, a),
            _ => self.expr_ty(env, a).or_else(|| {
                let s = self.shape(env, a);
                Some(Ty::logic(s.width, s.signed))
            }),
        }
    }

    fn system_call(&mut self, env: &Env, e: &SyntaxNode) -> Option<LogicVec> {
        let name = ast::first_text(e)?;
        let args = self.sys_args(e);
        let int = |v: i64| LogicVec::from_i64(32, v, true);
        match name {
            "$clog2" => {
                let Value::Logic(v) = self.eval_self(env, args.first()?) else {
                    return None;
                };
                if !v.is_known() {
                    return Some(LogicVec::xs(32));
                }
                let u = v.with_signed(false).to_biguint()?;
                let one = BigUint::from(1u32);
                if u <= one {
                    return Some(int(0));
                }
                Some(int(i64::try_from((u - one).bits()).unwrap_or(i64::MAX)))
            }
            "$bits" => {
                let arg = args.first()?;
                if self.is_string(env, arg) {
                    let Value::Str(s) = self.eval_self(env, arg) else {
                        return None;
                    };
                    return Some(int(s.len() as i64 * 8));
                }
                let t = self.arg_ty(env, arg)?;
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
                Value::Real(r) => Some(real_bits(r.trunc(), INT)),
                Value::Logic(v) => Some(to_shape(&v, INT)),
                Value::Str(_) | Value::Array(_) => None,
            },
            "$realtobits" | "$shortrealtobits" => {
                let r = real_of(self.eval_self(env, args.first()?))?;
                Some(match name {
                    "$realtobits" => LogicVec::from_u64(64, r.to_bits(), false),
                    _ => LogicVec::from_u64(32, u64::from((r as f32).to_bits()), false),
                })
            }
            "$size" | "$high" | "$low" | "$left" | "$right" | "$increment" => {
                let t = self.arg_ty(env, args.first()?)?;
                let dim = match args.get(1) {
                    Some(d) => usize::try_from(self.eval_self(env, d).as_i64()?.max(1) - 1).ok()?,
                    None => 0,
                };
                // LRM 20.7: `int` and the like are vectors.
                let implicit = (t.packed.is_empty() && t.elem_width > 1).then(|| t.msb_lsb());
                let dims = t.unpacked.iter().chain(&t.packed).chain(&implicit);
                let dims: Vec<(i64, i64)> = dims.copied().collect();
                let (l, r) = match dims.get(dim) {
                    Some(d) => *d,
                    None if dim == 0 => (i64::from(t.width()) - 1, 0),
                    None => return Some(LogicVec::xs(32)),
                };
                Some(int(match name {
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
            "$dimensions" | "$unpacked_dimensions" => {
                let t = self.arg_ty(env, args.first()?).filter(|t| !t.resizable)?;
                let packed = match t.packed.len() {
                    0 if t.is_string() || t.is_integral() && t.elem_width > 1 => 1,
                    n => n,
                };
                let packed = packed * usize::from(name == "$dimensions");
                Some(int((t.unpacked.len() + packed) as i64))
            }
            "$countbits" => {
                let v = flatten(&self.eval_self(env, args.first()?))?;
                let mut wanted = Vec::new();
                for a in args.iter().skip(1) {
                    wanted.push(flatten(&self.eval_self(env, a))?.get(0));
                }
                let count = (0..v.width())
                    .filter(|&i| wanted.contains(&v.get(i)))
                    .count();
                Some(int(count as i64))
            }
            "$countones" | "$onehot" | "$onehot0" | "$isunknown" => {
                let v = flatten(&self.eval_self(env, args.first()?))?;
                let ones = (0..v.width()).filter(|&i| v.get(i) == Bit::One).count();
                let unknown = !v.is_known();
                Some(match name {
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
                match ast::token_kinds(&first).next() {
                    Some(SyntaxKind::KwSigned) if bare => Some(CastTo::Sign(true)),
                    Some(SyntaxKind::KwUnsigned) if bare => Some(CastTo::Sign(false)),
                    // LRM 6.24.1: a const cast keeps the type.
                    Some(SyntaxKind::KwConst) => {
                        let operand = ast::last_expr(e)?;
                        Some(CastTo::Sign(self.shape(env, &operand).signed))
                    }
                    _ => Some(CastTo::Ty(self.resolve_type(env, &first))),
                }
            }
            SyntaxKind::TypeRefExpr => Some(CastTo::Ty(self.type_ref_ty(env, &first))),
            SyntaxKind::NameExpr => match self.lookup_expr(env, &first) {
                Some(Sym::Type(t)) => Some(CastTo::Ty(Rc::unwrap_or_clone(t))),
                _ => {
                    let w = self.size(env, &first).as_i64()?;
                    cast_width(w)
                }
            },
            k if ast::is_expr(k) => {
                let w = self.size(env, &first).as_i64()?;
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
        ast::child(f, SyntaxKind::DataType)
            .and_then(|dt| {
                self.read_header(Header::Result, frames, f, |e| e.resolve_type(&env, &dt))
            })
            .unwrap_or_else(|| Ty::logic(1, false))
    }

    /// Runs a constant function call (LRM 13.4.3).
    fn call_function(&mut self, env: &Env, e: &SyntaxNode) -> Option<Value> {
        let (f, frames) = self.call_target(env, e)?;
        let fname = ast::name_of(&f)?;
        if self.reads.len() >= CONST_CALL_DEPTH {
            self.steps_left = Some(0);
            if !std::mem::replace(&mut self.stopped, true) {
                let message = format!(
                    "constant function '{fname}' is called more than {CONST_CALL_DEPTH} levels deep"
                );
                self.diag(Code::ElabLimit, self.lib.span(e), message);
            }
            self.missing.get_or_insert(Missing::Reported);
            return None;
        }
        self.reads.push(Reads {
            frames: frames.clone(),
            names: Names::default(),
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
        args: &[Rc<Value>],
    ) -> Option<usize> {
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
            // A name missing before can be declared by now.
            let known = c.frames == frames;
            let reads: Vec<(String, Option<Sym>)> = c
                .reads
                .iter()
                .filter(|(_, s)| !known || s.is_none())
                .map(|(n, s)| (n.clone(), s.clone()))
                .collect();
            let mut ok = true;
            for (name, sym) in &reads {
                if self.lookup_frames(frames, name) != *sym {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Some(i);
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
        let actuals = self.actuals(env, &def_env.frames, &formals, e);
        let mut frame = Frame::default();
        let mut values = Vec::with_capacity(formals.len());
        for (Formal { name, ty, .. }, actual) in formals.iter().zip(&actuals) {
            let value = match actual {
                Some(Actual::Given(x)) => self.eval_to(env, x, ty),
                Some(Actual::Default(x, at)) => self.eval_to(at, x, ty),
                None => initial(ty),
            };
            let value = Rc::new(value);
            values.push(Rc::clone(&value));
            let ty = Rc::new(ty.clone());
            frame.names.insert(name.clone(), Sym::Const { value, ty });
        }
        let result = Sym::constant(initial(&ret_ty), ret_ty.clone());
        frame.names.insert(fname.to_string(), result);
        // LRM 13.4.3: a constant function has no side effects and reads only
        // its arguments and parameters defined before the call, so a call
        // with the same arguments whose outside names resolve the same way
        // has the same result.
        let key = (f.clone(), hash_args(&values));
        let span = self.lib.span(e);
        let outermost = self.steps_left.is_none();
        let same = self.find_call(&key, &def_env.frames, &values);
        if let Some(c) = same.and_then(|i| self.calls.get(&key)?.get(i)) {
            let (value, exhausted, missing) = (c.value.clone(), c.exhausted, c.missing.clone());
            self.diags.extend(c.diags.iter().cloned());
            self.missing_in_call(e, fname, missing);
            if exhausted {
                if outermost {
                    self.step_limit(fname, span);
                } else {
                    self.steps_left = Some(0);
                }
            }
            return value;
        }
        self.note_call(f, &def_env.frames);
        let mut fenv = Env {
            locals: vec![frame],
            ..def_env
        };
        let mark = self.diags.len();
        let watched = std::mem::replace(&mut self.watched, true);
        let outer_missing = self.missing.take();
        let sizes = self.sizes.take();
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
                Flow::Break | Flow::Continue | Flow::Leave(_) => break,
            }
        }
        self.fn_result = saved_ret;
        self.watched = watched;
        self.sizes = sizes;
        let missing = std::mem::replace(&mut self.missing, outer_missing);
        let exhausted = self.steps_left == Some(0);
        let missing = match exhausted {
            true => Some(Missing::Reported),
            false => missing,
        };
        self.missing_in_call(e, fname, missing.clone());
        if outermost {
            self.steps_left = None;
        } else if exhausted {
            return None;
        }
        let value = match ret {
            _ if exhausted => None,
            Some(v) => Some(v),
            None => match fenv.locals.first().and_then(|f| f.names.get(fname)) {
                Some(Sym::Const { value, .. }) => Some(Value::clone(value)),
                _ => None,
            },
        }
        .map(|v| convert(v, &ret_ty));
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
            missing,
            exhausted,
        });
        if exhausted {
            self.step_limit(fname, span);
        }
        value
    }

    /// Notes what had no value in the body of the function called in `e`.
    fn missing_in_call(&mut self, e: &SyntaxNode, fname: &str, missing: Option<Missing>) {
        let found = match missing {
            Some(Missing::Part { node, what, signal }) => Missing::Part {
                what: match node.kind() == SyntaxKind::CallExpr && what.contains(" in function ") {
                    true => what,
                    false => format!("{what} in function '{fname}'"),
                },
                node: e.clone(),
                signal,
            },
            Some(Missing::Reported) => Missing::Reported,
            None => return,
        };
        if self.watched && self.missing.is_none() {
            self.missing = Some(found);
        }
    }

    fn step_limit(&mut self, fname: &str, span: Option<verilox_span::Span>) {
        if std::mem::take(&mut self.stopped) {
            return;
        }
        self.diag(
            Code::ElabLimit,
            span,
            format!("constant function '{fname}' does not finish within {LOOP_BUDGET} steps"),
        );
    }

    /// What an assignment target names in a variable of a constant function.
    fn const_place(&mut self, env: &Env, target: &SyntaxNode) -> Option<ConstPlace> {
        let sub: Vec<SyntaxNode> = ast::exprs(target).collect();
        match target.kind() {
            SyntaxKind::NameExpr => {
                let name = ast::path_segments(target).pop()?;
                let ty = Rc::clone(local(env, &name)?.1);
                Some(ConstPlace {
                    name,
                    path: Vec::new(),
                    part: Part::Whole,
                    ty,
                })
            }
            SyntaxKind::ParenExpr => self.const_place(env, sub.first()?),
            SyntaxKind::MemberExpr => {
                let place = self.const_place(env, sub.first()?)?;
                let name = ast::name_of(target)?;
                let member = place.ty.members.iter().find(|m| m.name == name)?.clone();
                place.bits(i64::from(member.offset), member.ty)
            }
            SyntaxKind::SelectExpr => {
                let mut place = self.const_place(env, sub.first()?)?;
                let range = place.ty.unpacked.first().copied();
                if let (Part::Whole, Some(range)) = (&place.part, range) {
                    let first = self.eval_self(env, sub.get(1)?).as_i64();
                    let Some(second) = sub.get(2) else {
                        place.ty = Rc::new(select_elem(&place.ty));
                        match first.and_then(|i| place_in(range, i)) {
                            Some(k) => place.path.push(k),
                            None => place.part = Part::Outside,
                        }
                        return Some(place);
                    };
                    let second = self.size(env, second).as_i64()?;
                    let (a, b) = slice_run(range, target, first?, second)?;
                    let last = b.checked_sub(a).filter(|n| *n < i64::from(MAX_ELEMENTS))?;
                    place.ty = Rc::new(slice_ty(&place.ty, (0, last)));
                    place.part = Part::Run(a);
                    return Some(place);
                }
                if range.is_none() && place.ty.is_string() {
                    return None;
                }
                match self.pick(env, target, &sub, &place.ty)? {
                    Picked::Fixed { lsb, ty, .. } => place.bits(i64::from(lsb), ty),
                    Picked::Partly { lsb, below, ty, .. } => {
                        place.bits(i64::from(lsb) - i64::from(below), ty)
                    }
                    Picked::Outside { ty } | Picked::Run { ty, .. } => {
                        place.ty = Rc::new(ty);
                        place.part = Part::Outside;
                        Some(place)
                    }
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
        let written =
            if matches!(lhs.kind(), ConcatExpr | StreamingExpr) || target_pattern(lhs).is_some() {
                self.assign_parts(env, lhs, rhs, op)
            } else {
                self.const_place(env, lhs).and_then(|place| {
                    let value = match op {
                        Eq => self.eval_to(env, rhs, &place.ty),
                        _ => {
                            let old = read_place(env, &place)?;
                            convert(self.compound(env, &old, rhs, op)?, &place.ty)
                        }
                    };
                    write_place(env, &place, value)
                })
            };
        if written.is_none() {
            self.no_value(env, lhs);
        }
    }

    /// Assigns to a concatenation, a streaming concatenation or a pattern.
    fn assign_parts(
        &mut self,
        env: &mut Env,
        lhs: &SyntaxNode,
        rhs: &SyntaxNode,
        op: SyntaxKind,
    ) -> Option<()> {
        let mut places = Vec::new();
        for target in target_parts(lhs) {
            places.push(self.const_place(env, &target)?);
        }
        let widths = places.iter().map(|p| total_width(&p.ty));
        let total = widths.fold(0, u32::saturating_add).max(1);
        let bits = if op != SyntaxKind::Eq {
            let old = places.iter().map(|p| flatten(&read_place(env, p)?));
            let old = LogicVec::concat(&old.collect::<Option<Vec<_>>>()?)?;
            flatten(&self.compound(env, &Value::Logic(old), rhs, op)?)?
        } else if lhs.kind() == SyntaxKind::StreamingExpr {
            self.unstream(env, lhs, rhs, total)?
        } else {
            let ty = match lhs.kind() {
                SyntaxKind::CastExpr => self.expr_ty(env, lhs)?,
                _ => Ty::logic(total, false),
            };
            flatten(&self.eval_cast(env, rhs, &ty))?
        };
        let mut top = i64::from(total);
        for place in places {
            let width = total_width(&place.ty);
            top -= i64::from(width);
            let part = unflatten(&bits.part_select(Some(top), width), &place.ty);
            write_place(env, &place, convert(part, &place.ty))?;
        }
        Some(())
    }

    /// LRM 11.4.14.3: the bits that `lhs`, a streaming concatenation of
    /// `total` bits, takes from the left of `rhs`.
    fn unstream(
        &mut self,
        env: &Env,
        lhs: &SyntaxNode,
        rhs: &SyntaxNode,
        total: u32,
    ) -> Option<LogicVec> {
        let bits = match self.eval_self(env, rhs) {
            Value::Str(s) => string_bits(&s),
            v => flatten(&v)?,
        };
        let spare = bits.width().checked_sub(total)?;
        let bits = bits.part_select(Some(i64::from(spare)), total);
        if ast::has_token(lhs, SyntaxKind::Shr) {
            return Some(bits);
        }
        let size = self.slice_size(env, stream_parts(lhs)?.1.as_ref())?;
        let mut out = LogicVec::zeros(total);
        for i in 0..total {
            out.set(i, bits.get(streamed(i, size, total)));
        }
        Some(out)
    }

    /// The value of `old op rhs` for the compound assignment `op`.
    fn compound(
        &mut self,
        env: &Env,
        old: &Value,
        rhs: &SyntaxNode,
        op: SyntaxKind,
    ) -> Option<Value> {
        use SyntaxKind::*;
        if matches!(old, Value::Real(_)) || self.is_real(env, rhs) {
            let right = real_of(self.eval_self(env, rhs))?;
            return real_op(op, real_of(old.clone())?, right).map(Value::Real);
        }
        let old = flatten(old)?;
        let own = self.shape(env, rhs);
        let (old, shape) = if matches!(op, ShlEq | ShrEq | AShlEq | AShrEq) {
            (old, own)
        } else {
            let shape = Shape {
                width: old.width().max(own.width).max(1),
                signed: old.is_signed() && own.signed,
            };
            (to_shape(&old, shape), shape)
        };
        let r = self.eval_at(env, rhs, shape);
        Some(Value::Logic(match op {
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
            AShrEq => old.ashr(&r),
            _ => return None,
        }))
    }

    fn incdec(&mut self, env: &mut Env, e: &SyntaxNode) {
        let Some(target) = ast::first_expr(e) else {
            return;
        };
        let written = self.const_place(env, &target).and_then(|place| {
            let value = step_value(&read_place(env, &place)?, e)?;
            write_place(env, &place, convert(value, &place.ty))
        });
        if written.is_none() {
            self.no_value(env, &target);
        }
    }

    /// Runs a step expression such as `i++` or `i = i + 1` on `env`'s
    /// locals.
    pub(crate) fn step(&mut self, env: &mut Env, e: &SyntaxNode) {
        match e.kind() {
            SyntaxKind::IncDecExpr => self.incdec(env, e),
            SyntaxKind::AssignExpr => {
                let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
                let op = ast::token_kinds(e)
                    .find(|k| is_assign_op(*k))
                    .unwrap_or(SyntaxKind::Eq);
                if let (Some(l), Some(r)) = (sub.first(), sub.get(1)) {
                    self.assign_var(env, l, r, op);
                }
            }
            _ => {}
        }
    }

    /// Runs `f`, which evaluates `e`, and what `e` changes: the assignments in
    /// it before, as their value is that of their target, and the increments
    /// after.
    fn with_effects<T>(
        &mut self,
        env: &mut Env,
        e: &SyntaxNode,
        f: impl FnOnce(&mut Self, &mut Env) -> T,
    ) -> T {
        let inside = match self.effects.get(e) {
            Some(known) => Rc::clone(known),
            None => {
                let found: Rc<[SyntaxNode]> = effects(e).into_iter().map(|(x, _)| x).collect();
                self.effects.insert(e.clone(), Rc::clone(&found));
                found
            }
        };
        let (assigns, steps): (Vec<_>, Vec<_>) = inside
            .iter()
            .partition(|x| x.kind() == SyntaxKind::AssignExpr);
        for x in assigns {
            if self.is_reached(env, x, e) {
                self.step(env, x);
            }
        }
        let value = f(self, env);
        let reached: Vec<_> = steps
            .into_iter()
            .filter(|x| self.is_reached(env, x, e))
            .collect();
        for x in reached {
            self.step(env, x);
        }
        value
    }

    /// Whether evaluating `e` evaluates `x` inside it (LRM 11.3.5, 11.4.11).
    fn is_reached(&mut self, env: &Env, x: &SyntaxNode, e: &SyntaxNode) -> bool {
        use SyntaxKind::*;
        let inside = x.ancestors().take_while(|a| a != e).collect::<Vec<_>>();
        inside.iter().all(|at| {
            let Some(parent) = at.parent() else {
                return true;
            };
            let sub: Vec<SyntaxNode> = ast::exprs(&parent).collect();
            let skips = match (parent.kind(), ast::operator(&parent)) {
                (BinaryExpr, Some(AmpAmp | Arrow)) if sub.get(1) == Some(at) => false,
                (BinaryExpr, Some(PipePipe)) if sub.get(1) == Some(at) => true,
                (ConditionalExpr, _) if sub.get(1) == Some(at) => false,
                (ConditionalExpr, _) if sub.get(2) == Some(at) => true,
                _ => return true,
            };
            sub.first()
                .is_none_or(|c| truth(&self.eval_self(env, c)) != Some(skips))
        })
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

    /// Whether the condition of a loop holds, with what evaluating it changes.
    fn holds(&mut self, env: &mut Env, e: &SyntaxNode) -> bool {
        self.with_effects(env, e, |me, env| truth(&me.eval_self(env, e)) == Some(true))
    }

    /// Runs a statement that sees the pattern variables `binds`.
    fn exec_bound(&mut self, env: &mut Env, s: &SyntaxNode, binds: Vec<ItemArg>) -> Flow {
        if binds.is_empty() {
            return self.exec(env, s);
        }
        let outer = Rc::clone(&env.items);
        Rc::make_mut(&mut env.items).extend(binds);
        let flow = self.exec(env, s);
        env.items = outer;
        flow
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
                let base = match ast::child(s, DataType) {
                    Some(dt) => {
                        let ty = self.resolve_type(env, &dt);
                        self.local_enum(env, &dt, &ty);
                        ty
                    }
                    None => Ty::logic(1, false),
                };
                for d in ast::children(s, Declarator) {
                    let Some(name) = ast::name_of(&d).filter(|n| !types_argument(s, n)) else {
                        continue;
                    };
                    let ty = self.with_unpacked(env, &d, base.clone());
                    if ty.resizable {
                        self.no_value(env, &d);
                    }
                    let count = ty.unpacked_sizes();
                    let count = count.iter().copied().fold(1, u32::saturating_mul);
                    if count > MAX_ELEMENTS {
                        let message = format!(
                            "array '{name}' of a constant function has {count} elements, more than {MAX_ELEMENTS}"
                        );
                        self.diag(Code::ElabLimit, self.lib.span(&d), message);
                        self.steps_left = Some(0);
                        self.stopped = true;
                        return Flow::Return(None);
                    }
                    let init = ast::first_expr(&d);
                    let value = self.with_effects(env, &d, |me, env| match &init {
                        Some(init) => me.eval_to(env, init, &ty),
                        None => initial(&ty),
                    });
                    if let Some(f) = env.locals.last_mut() {
                        f.names.insert(name, Sym::constant(value, ty));
                    }
                }
                Flow::Next
            }
            ParamDecl => {
                self.local_param(env, s);
                Flow::Next
            }
            TypedefDecl => {
                self.local_typedef(env, s);
                Flow::Next
            }
            ImportDecl | LetDecl => {
                self.local_names(env, s);
                Flow::Next
            }
            SeqBlock | LabeledStmt => {
                let declares = |c: SyntaxNode| {
                    matches!(
                        c.kind(),
                        DataDecl | ParamDecl | TypedefDecl | ImportDecl | LetDecl
                    )
                };
                let scope = s.children().any(declares);
                if scope {
                    env.locals.push(Frame::default());
                }
                let mut flow = Flow::Next;
                for c in s.children() {
                    if matches!(c.kind(), Name | EndLabel | Attribute) {
                        continue;
                    }
                    flow = self.exec(env, &c);
                    if !matches!(flow, Flow::Next) {
                        break;
                    }
                }
                if scope {
                    env.locals.pop();
                }
                left(flow, s)
            }
            AssignStmt => {
                let sub: Vec<SyntaxNode> = ast::exprs(s).collect();
                let op = ast::token_kinds(s).find(|k| is_assign_op(*k)).unwrap_or(Eq);
                let op = if op == Le { Eq } else { op };
                if let (Some(l), Some(r)) = (sub.first(), sub.last()) {
                    self.with_effects(env, s, |me, env| me.assign_var(env, l, r, op));
                }
                Flow::Next
            }
            ExprStmt => {
                if let Some(e) = ast::first_expr(s) {
                    if e.kind() == CallExpr {
                        self.no_value(env, &e);
                    }
                    self.with_effects(env, s, |me, env| me.step(env, &e));
                }
                Flow::Next
            }
            ReturnStmt => {
                let Some(e) = ast::first_expr(s) else {
                    return Flow::Return(None);
                };
                let ty = self.fn_result.clone();
                Flow::Return(Some(self.with_effects(env, &e, |me, env| match ty {
                    Some(ty) => me.eval_to(env, &e, &ty),
                    None => me.eval_self(env, &e),
                })))
            }
            DisableStmt => match ast::first_expr(s)
                .as_ref()
                .and_then(|x| ast::path_segments(x).pop())
            {
                Some(name) => Flow::Leave(name),
                None => {
                    self.no_value(env, s);
                    Flow::Next
                }
            },
            BreakStmt => Flow::Break,
            ContinueStmt => Flow::Continue,
            IfStmt => {
                let cond = ast::first_expr(s);
                let branches: Vec<SyntaxNode> = s
                    .children()
                    .filter(|c| !ast::is_expr(c.kind()) && c.kind() != Attribute)
                    .collect();
                let Some(cond) = cond else {
                    return Flow::Next;
                };
                let (taken, binds) =
                    self.with_effects(env, &cond, |me, env| me.cond_holds(env, &cond));
                match branches.get(usize::from(!taken)) {
                    Some(b) => self.exec_bound(env, b, binds),
                    None => Flow::Next,
                }
            }
            CaseStmt => {
                let Some(sel) = ast::first_expr(s) else {
                    return Flow::Next;
                };
                if ast::has_token(s, KwMatches) {
                    let taken = self.with_effects(env, &sel, |me, env| me.case_match(env, s, &sel));
                    return match taken {
                        Some((stmt, binds)) => self.exec_bound(env, &stmt, binds),
                        None => Flow::Next,
                    };
                }
                let kind = case_kind(s);
                let labels = ast::children(s, CaseItem).flat_map(|i| ast::exprs(&i));
                let selector =
                    self.with_effects(env, &sel, |me, env| me.case_selector(env, &sel, labels));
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
                    let hit = ast::exprs(&item)
                        .collect::<Vec<_>>()
                        .iter()
                        .any(|l| self.case_hit(env, &selector, l, kind));
                    if hit {
                        return stmt.map_or(Flow::Next, |st| self.exec(env, &st));
                    }
                }
                default.map_or(Flow::Next, |st| self.exec(env, &st))
            }
            ForStmt => {
                env.locals.push(Frame::default());
                for init in ast::children(s, ForInit) {
                    let sub: Vec<SyntaxNode> = ast::exprs(&init).collect();
                    if let Some(dt) = ast::for_init_type(&init) {
                        let ty = self.resolve_type(env, &dt);
                        if let (Some(name), Some(v)) = (ast::name_of(&init), sub.first()) {
                            let value = self.eval_to(env, v, &ty);
                            if let Some(f) = env.locals.last_mut() {
                                f.names.insert(name, Sym::constant(value, ty));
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
                    if cond.as_ref().is_some_and(|c| !self.holds(env, c)) {
                        break;
                    }
                    if let Some(b) = &body {
                        match self.exec(env, b) {
                            Flow::Break => break,
                            Flow::Next | Flow::Continue => {}
                            other => {
                                flow = other;
                                break;
                            }
                        }
                    }
                    for st in &steps {
                        let from = ast::last_expr(st);
                        self.with_effects(env, from.as_ref().unwrap_or(st), |me, env| {
                            me.step(env, st)
                        });
                    }
                    self.tick();
                }
                env.locals.pop();
                flow
            }
            ForeachStmt => {
                let Some(indexes) = self.indexes(env, s) else {
                    self.no_value(env, s);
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
                        None | Some(Flow::Next | Flow::Continue) => {}
                        Some(other) => {
                            flow = other;
                            break;
                        }
                    }
                    self.tick();
                }
                env.locals.pop();
                flow
            }
            WhileStmt | RepeatStmt | DoWhileStmt | ForeverStmt => {
                let cond = ast::first_expr(s);
                let body = s.children().find(|c| !ast::is_expr(c.kind()));
                let mut remaining = match &cond {
                    Some(c) if s.kind() == RepeatStmt => self
                        .with_effects(env, c, |me, env| me.eval_self(env, c))
                        .as_i64()
                        .unwrap_or(0),
                    _ => i64::MAX,
                };
                let mut first = s.kind() == DoWhileStmt;
                while self.steps_remain() && remaining > 0 {
                    if matches!(s.kind(), WhileStmt | DoWhileStmt)
                        && !first
                        && !cond.as_ref().is_some_and(|c| self.holds(env, c))
                    {
                        break;
                    }
                    first = false;
                    if let Some(b) = &body {
                        match self.exec(env, b) {
                            Flow::Break => break,
                            Flow::Next | Flow::Continue => {}
                            other => return other,
                        }
                    }
                    remaining -= 1;
                    self.tick();
                }
                Flow::Next
            }
            NullStmt | VerifSkip | Name | EndLabel | Attribute => Flow::Next,
            _ => {
                self.no_value(env, s);
                Flow::Next
            }
        }
    }

    /// Type of a `DataType` node.
    pub(crate) fn resolve_type(&mut self, env: &Env, dt: &SyntaxNode) -> Ty {
        use SyntaxKind::*;
        let first = ast::token_kinds(dt).next();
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
            match found {
                Some(Sym::Type(t)) => Rc::unwrap_or_clone(t),
                Some(_) => Ty::logic(1, false),
                None => self.completed_type(env, &tn, &segs).unwrap_or_else(|| {
                    self.unknown_type(env, &tn, &segs);
                    Ty::logic(1, false)
                }),
            }
        } else if let Some(x) = ast::child(dt, MemberExpr) {
            self.port_type(env, &x)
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
        let named = dt
            .children()
            .any(|c| matches!(c.kind(), TypeName | StructType | EnumType));
        let dims: Vec<SyntaxNode> = ast::children(dt, PackedDim).collect();
        self.with_packed(env, ty, &dims, named, dt)
    }

    /// `ty` with the packed dimensions `dims` around it, written in `at`.
    fn with_packed(
        &mut self,
        env: &Env,
        mut ty: Ty,
        dims: &[SyntaxNode],
        named: bool,
        at: &SyntaxNode,
    ) -> Ty {
        let dims: Vec<(i64, i64)> = dims.iter().filter_map(|d| self.dim_range(env, d)).collect();
        if !dims.is_empty() {
            if ty.packed.is_empty()
                && ty.elem_width > 1
                && !matches!(ty.base, Base::Struct | Base::Union | Base::Enum)
            {
                ty.packed.push((i64::from(ty.elem_width) - 1, 0));
                ty.elem_width = 1;
            }
            // LRM 7.4.1: an array of a named signed type has signed elements
            // and is unsigned as a whole.
            if named {
                let signs = ty.elem_signs << 1 | u64::from(ty.signed);
                ty.elem_signs = signs.checked_shl(dims.len() as u32 - 1).unwrap_or(0);
                ty.signed = false;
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
                self.wide_type(at);
            }
        }
        if ty.width() > MAX_WIDTH {
            self.wide_type(at);
            ty = Ty::logic(1, false);
        }
        ty
    }

    /// The type an expression names: `t`, `p::t`, or `t [3:0]`, which reads
    /// like a select.
    pub(crate) fn named_type(&mut self, env: &Env, e: &SyntaxNode) -> Option<Ty> {
        let mut dims = Vec::new();
        let mut base = e.clone();
        while base.kind() == SyntaxKind::SelectExpr && ast::has_token(&base, SyntaxKind::Colon) {
            let inner = ast::first_expr(&base)?;
            dims.push(std::mem::replace(&mut base, inner));
        }
        let Some(Sym::Type(ty)) = self.lookup_expr(env, &base) else {
            return None;
        };
        dims.reverse();
        Some(self.with_packed(env, Rc::unwrap_or_clone(ty), &dims, true, e))
    }

    /// LRM 6.23: `type(data_type)` is that type, `type(expr)` the type of
    /// the expression.
    fn type_op_ty(&mut self, env: &Env, dt: &SyntaxNode) -> Ty {
        if let Some(inner) = ast::child(dt, SyntaxKind::DataType) {
            return self.resolve_type(env, &inner);
        }
        let Some(x) = ast::first_expr(dt) else {
            return Ty::logic(1, false);
        };
        if let Some(t) = self.named_type(env, &x) {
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
        ast::child(e, TypeRefExpr)?;
        let [Some(a), Some(b)] = &ast::operands(e) else {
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
        let base = usize::from(d.kind() == SyntaxKind::SelectExpr);
        let sub: Vec<SyntaxNode> = ast::exprs(d).skip(base).collect();
        let first = sub.first()?;
        // A queue or an associative array.
        let index_type = d.kind() == SyntaxKind::UnpackedDim
            && match self.lookup_expr(env, first) {
                Some(sym) => matches!(sym, Sym::Type(_)),
                None => ast::segments(first)
                    .next()
                    .is_some_and(|n| self.is_opaque(n)),
            };
        if index_type || is_dollar(first) {
            return None;
        }
        for x in &sub {
            self.const_names(env, x, false);
        }
        let mut bound = |x: &SyntaxNode| self.constant(|me| me.size(env, x)).as_i64();
        let l = bound(first);
        let r = sub.get(1).map(bound);
        if l.is_none() || r == Some(None) {
            self.unsized_dims.extend(self.lib.span(d));
        }
        let l = l?;
        let range = match r {
            Some(r) => (l, r?),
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
                    let ty = self.with_unpacked(env, &d, ty.clone());
                    // LRM 7.2.2: only unpacked structures give members a default.
                    let init = ast::last_expr(&d);
                    let default = init.as_ref().filter(|_| !packed && !union).map(|x| {
                        self.shape_check(env, &ty, x, self.lib.span(x));
                        self.eval_to(env, x, &ty)
                    });
                    let at = init.filter(|_| packed).and_then(|x| self.lib.span(&x));
                    if let Some(span) = at.filter(|s| self.const_seen.insert(*s)) {
                        let message =
                            format!("member '{name}' of a packed structure has a default value");
                        self.diag(Code::PackedInit, Some(span), message);
                    }
                    members.push(Member {
                        name,
                        ty,
                        offset: 0,
                        default,
                    });
                }
            }
        }
        let count = members.iter().map(|m| m.ty.leaves.max(1));
        let leaves = count.fold(0, u32::saturating_add);
        let depth = members.iter().map(|m| m.ty.depth).max().unwrap_or(0) + 1;
        if leaves > MAX_MEMBERS || depth > MAX_MEMBER_DEPTH {
            let message = if leaves > MAX_MEMBERS {
                format!("structure has more than {MAX_MEMBERS} members")
            } else {
                format!("structures nest more than {MAX_MEMBER_DEPTH} levels deep")
            };
            self.diag(Code::ElabLimit, self.lib.span(st), message);
            return Ty::logic(1, false);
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
        t.leaves = leaves;
        t.depth = depth;
        t.tag_width = tag_width;
        t.is_packed = packed;
        t.origin = self.lib.span(st);
        t.four_state = members.iter().any(|m| m.ty.four_state);
        t.members = members.into();
        t
    }

    /// LRM 6.19: a sized literal enum value must have the size of the base.
    fn enum_value_size(&mut self, env: &Env, x: &SyntaxNode, name: &str, width: u32) {
        let sized = x.kind() == SyntaxKind::LiteralExpr
            && ast::token_kinds(x).next() == Some(SyntaxKind::IntLiteral)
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

    /// LRM 6.19: whether the cast of an enum value to the base type only cuts
    /// off zeros, or copies of the sign when the type is signed.
    fn fits_enum(&mut self, env: &Env, x: &SyntaxNode, base: &Ty) -> bool {
        let (own, width) = (self.shape(env, x), base.width().max(1));
        if own.width <= width || !self.is_const(env, x) {
            return true;
        }
        let v = self.eval_at(env, x, own);
        let kept = v.resize(width).with_signed(base.signed).resize(own.width);
        !v.is_known() || kept.to_binary_string() == v.to_binary_string()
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
        let mut wraps = false;
        let mut seen: HashMap<String, String> = HashMap::new();
        for en in ast::children(et, SyntaxKind::Enumerator) {
            let Some(name) = ast::name_of(&en) else {
                continue;
            };
            let init: Vec<SyntaxNode> = ast::exprs(&en).collect();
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
                    .filter_map(|x| self.constant(|me| me.eval_self(env, x)).as_i64())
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
                    (0, Some(x)) => match self.constant(|me| me.eval_to(env, x, &base)) {
                        Value::Logic(v) => v,
                        _ => next.clone(),
                    },
                    _ => next.clone(),
                };
                let fits = match (k, value_expr) {
                    (0, Some(x)) => self.fits_enum(env, x, &base),
                    _ => !wraps,
                };
                if !fits {
                    let msg = format!("enum value of '{n}' does not fit in {width} bits");
                    self.diag(Code::EnumValue, self.lib.span(&en), msg);
                }
                let key = v.to_binary_string();
                match seen.get(&key) {
                    _ if !fits => {}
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
                wraps = next.lt(&v).to_bool() == Some(true);
                values.push((n, v));
            }
        }
        base.base = Base::Enum;
        base.enum_values = values.into();
        base.origin = self.lib.span(et);
        base.name = None;
        base.elem_name = None;
        base
    }
}

/// The operands of a streaming concatenation and its slice size.
pub(crate) fn stream_parts(e: &SyntaxNode) -> Option<(Vec<SyntaxNode>, Option<SyntaxNode>)> {
    let braces = e
        .children_with_tokens()
        .filter(|t| t.kind() == SyntaxKind::LBrace);
    let start = braces.last()?.text_range().start();
    let (items, size): (Vec<_>, Vec<_>) =
        e.children().partition(|c| c.text_range().start() > start);
    let plain = items.iter().all(|x| ast::is_expr(x.kind()));
    plain.then(|| (items, size.into_iter().next()))
}

/// The value of a `case` selector: a type, a real or string value, or bits
/// at the width and sign they are compared at.
pub(crate) enum Selector {
    Type(Ty),
    Value(Value),
    Bits(LogicVec, Shape),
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

fn step_value(v: &Value, e: &SyntaxNode) -> Option<Value> {
    match v {
        Value::Logic(v) => Some(Value::Logic(stepped(v, e))),
        Value::Real(r) if ast::has_token(e, SyntaxKind::PlusPlus) => Some(Value::Real(r + 1.0)),
        Value::Real(r) => Some(Value::Real(r - 1.0)),
        Value::Str(_) | Value::Array(_) => None,
    }
}

/// Most constant function calls inside each other. Each takes up to 14 KB of
/// stack in a release build.
const CONST_CALL_DEPTH: usize = 64;

/// A constant unpacked array: the part of `root` that the indexes in `path`
/// lead to.
struct ConstArray {
    root: Rc<Value>,
    path: Vec<usize>,
    range: (i64, i64),
    elem: Ty,
}

impl ConstArray {
    fn items(&self) -> Option<&[Value]> {
        match element(&self.root, &self.path)? {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }
}

/// The position from the left of index `i` in a dimension.
fn position((l, r): (i64, i64), i: i64) -> Option<i64> {
    if l <= r {
        i.checked_sub(l)
    } else {
        l.checked_sub(i)
    }
}

/// The position of the element with index `i`, `None` outside the dimension.
fn place_in(range: (i64, i64), i: i64) -> Option<usize> {
    let k = u32::try_from(position(range, i)?).ok()?;
    (k < dim_size(range)).then_some(k as usize)
}

/// The positions of the first and the last element of the slice `e` with
/// these bounds, or with a start and a width.
fn slice_run(range: (i64, i64), e: &SyntaxNode, first: i64, second: i64) -> Option<(i64, i64)> {
    let last = if ast::has_token(e, SyntaxKind::PlusColon) {
        first.checked_add(second)?.checked_sub(1)?
    } else if ast::has_token(e, SyntaxKind::MinusColon) {
        first.checked_sub(second)?.checked_add(1)?
    } else {
        second
    };
    let (a, b) = (position(range, first)?, position(range, last)?);
    Some((a.min(b), a.max(b)))
}

fn element<'v>(root: &'v Value, path: &[usize]) -> Option<&'v Value> {
    path.iter().try_fold(root, |v, &k| match v {
        Value::Array(items) => items.get(k),
        _ => None,
    })
}

/// What an assignment target names in the variable `name` of a constant
/// function: the element that the indexes in `path` lead to, or a part of it.
struct ConstPlace {
    name: String,
    path: Vec<usize>,
    part: Part,
    ty: Rc<Ty>,
}

/// LRM 7.4.6, 11.5.1: what a part has outside the variable is not written.
enum Part {
    Whole,
    /// The elements of an array from this position on.
    Run(i64),
    /// The bits of a vector from this one on, as far as they are in `within`,
    /// the element or member they were selected from.
    Bits(i64, Range<i64>),
    Outside,
}

impl ConstPlace {
    /// The part of type `ty` from bit `lsb` of this vector on.
    fn bits(mut self, lsb: i64, ty: Ty) -> Option<ConstPlace> {
        let width = i64::from(total_width(&self.ty));
        self.part = match self.part {
            Part::Whole => Part::Bits(lsb, 0..width),
            Part::Bits(from, within) => {
                let end = within.end.min(from.checked_add(width)?);
                Part::Bits(from.checked_add(lsb)?, within.start.max(from)..end)
            }
            Part::Outside => Part::Outside,
            Part::Run(_) => return None,
        };
        self.ty = Rc::new(ty);
        Some(self)
    }
}

/// The targets in a concatenation, a streaming concatenation or a pattern,
/// at every depth.
fn target_parts(lhs: &SyntaxNode) -> Vec<SyntaxNode> {
    let parts = match (lhs.kind(), target_pattern(lhs)) {
        (_, Some(pattern)) => ast::exprs(&pattern).collect(),
        (SyntaxKind::ConcatExpr, _) => ast::exprs(lhs).collect(),
        (SyntaxKind::StreamingExpr, _) => stream_parts(lhs).map_or(Vec::new(), |(items, _)| items),
        _ => return vec![lhs.clone()],
    };
    parts.iter().flat_map(target_parts).collect::<Vec<_>>()
}

/// Where a streaming concatenation of `total` bits in slices of `size` puts
/// bit `i` of its operands (LRM 11.4.14.2).
fn streamed(i: u32, size: u32, total: u32) -> u32 {
    let lsb = i - i % size;
    total - lsb - size.min(total - lsb) + i % size
}

/// Most elements of an array in a constant function or of a constant slice.
const MAX_ELEMENTS: u32 = 1 << 16;

/// The value of a variable that has none yet: x, or 0 for a 2-state type.
fn unset(ty: &Ty) -> Value {
    start(ty, false)
}

/// The value a variable of type `ty` starts with: that of [`unset`] with the
/// defaults of structure members.
pub(crate) fn initial(ty: &Ty) -> Value {
    start(ty, true)
}

fn start(ty: &Ty, defaults: bool) -> Value {
    if let Some(&dim) = ty.unpacked.first() {
        return Value::Array(vec![
            start(&select_elem(ty), defaults);
            dim_size(dim) as usize
        ]);
    }
    if ty.is_real() {
        return Value::Real(0.0);
    }
    if ty.is_string() {
        return Value::Str(String::new());
    }
    let mut out = LogicVec::xs(ty.width().max(1));
    if ty.base == Base::Struct && !ty.is_packed {
        for m in ty.members.iter() {
            let value = match &m.default {
                Some(v) if defaults => v.clone(),
                _ => start(&m.ty, defaults),
            };
            if let Some(bits) = flatten(&value) {
                put_bits(&mut out, m.offset, &bits);
            }
        }
    }
    Value::Logic(fit(&out, ty))
}

/// LRM 11.4.11: `cond ? a : b` with an unknown condition.
fn undecided(cond: &Value, a: Value, b: Value, ty: &Ty) -> Value {
    match (cond, a, b) {
        (_, a, b) if a == b => a,
        // Elements that differ get the default of their type.
        (_, Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            let elem = select_elem(ty);
            let one = |(a, b)| if a == b { a } else { unset(&elem) };
            Value::Array(a.into_iter().zip(b).map(one).collect())
        }
        (Value::Logic(c), Value::Logic(a), Value::Logic(b)) => {
            Value::Logic(fit(&LogicVec::conditional(c, &a, &b), ty))
        }
        _ => unset(ty),
    }
}

fn local<'e>(env: &'e Env, name: &str) -> Option<(&'e Value, &'e Rc<Ty>)> {
    let mut frames = env.locals.iter().rev();
    frames.find_map(|f| match f.names.get(name) {
        Some(Sym::Const { value, ty }) => Some((&**value, ty)),
        _ => None,
    })
}

fn read_place(env: &Env, place: &ConstPlace) -> Option<Value> {
    let value = element(local(env, &place.name)?.0, &place.path)?;
    match (&place.part, value) {
        (Part::Whole, v) => Some(v.clone()),
        (Part::Run(first), Value::Array(items)) => {
            let outside = unset(&select_elem(&place.ty));
            let item = |k: i64| usize::try_from(first + k).ok().and_then(|k| items.get(k));
            let count = i64::from(dim_size(*place.ty.unpacked.first()?));
            let items = (0..count).map(|k| item(k).unwrap_or(&outside).clone());
            Some(Value::Array(items.collect()))
        }
        (Part::Bits(lsb, within), Value::Logic(all)) => {
            let mut bits = all.part_select(Some(*lsb), total_width(&place.ty).max(1));
            for (at, k) in (*lsb..).zip(0..bits.width()) {
                if !within.contains(&at) {
                    bits.set(k, Bit::X);
                }
            }
            Some(convert(unflatten(&bits, &place.ty), &place.ty))
        }
        (Part::Outside, _) => Some(unset(&place.ty)),
        _ => None,
    }
}

/// Stores `value`, which has the type of `place`.
fn write_place(env: &mut Env, place: &ConstPlace, value: Value) -> Option<()> {
    let mut frames = env.locals.iter_mut().rev();
    let root = frames.find_map(|f| match f.names.get_mut(&place.name) {
        Some(Sym::Const { value, .. }) => Some(value),
        _ => None,
    })?;
    if matches!(place.part, Part::Outside) {
        return Some(());
    }
    let mut old = Rc::make_mut(root);
    for &k in &place.path {
        let Value::Array(items) = old else {
            return None;
        };
        old = items.get_mut(k)?;
    }
    match (&place.part, old, value) {
        (Part::Whole, old, value) => *old = value,
        (Part::Run(first), Value::Array(items), Value::Array(new)) => {
            for (k, x) in (*first..).zip(new) {
                if let Some(item) = usize::try_from(k).ok().and_then(|k| items.get_mut(k)) {
                    *item = x;
                }
            }
        }
        (Part::Bits(lsb, within), Value::Logic(all), value) => {
            let bits = flatten(&value)?;
            for (at, k) in (*lsb..).zip(0..bits.width()) {
                let inside = within.contains(&at).then(|| u32::try_from(at).ok());
                if let Some(at) = inside.flatten().filter(|at| *at < all.width()) {
                    all.set(at, bits.get(k));
                }
            }
        }
        _ => return None,
    }
    Some(())
}

/// The value of type `ty` with these bits, the reverse of `flatten`.
pub(crate) fn unflatten(bits: &LogicVec, ty: &Ty) -> Value {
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

/// Whether values of the type are vectors: neither arrays, reals nor strings.
fn is_vector(t: &Ty) -> bool {
    t.unpacked.is_empty() && !t.is_real() && !t.is_string()
}

/// An array or a structure, other than a vector.
pub(crate) fn is_aggregate(t: &Ty) -> bool {
    !t.unpacked.is_empty()
        || t.packed.len() > 1
        || (t.base == Base::Struct && !t.members.is_empty())
}

/// A structure or union, not an array of them.
pub(crate) fn is_structure(t: &Ty) -> bool {
    t.unpacked.is_empty() && t.packed.is_empty() && !t.members.is_empty()
}

impl PatternItems {
    /// What the keys give each member of the structure `ty`, the first key
    /// of a member counts.
    pub(crate) fn by_member(&self, ty: &Ty) -> Vec<Option<&SyntaxNode>> {
        let mut values = vec![None; ty.members.len()];
        for (key, value) in &self.keyed {
            if let Some(slot) = member_key(ty, key).and_then(|k| values.get_mut(k)) {
                slot.get_or_insert(value);
            }
        }
        values
    }
}

/// The member of the structure `ty` that a key in a pattern names.
pub(crate) fn member_key(ty: &Ty, key: &SyntaxNode) -> Option<usize> {
    let path = (key.kind() == SyntaxKind::NameExpr).then(|| ast::path_segments(key))?;
    let [name] = path.as_slice() else {
        return None;
    };
    ty.members.iter().position(|m| m.name == *name)
}

pub(crate) fn same_type(a: &Ty, b: &Ty) -> bool {
    a.base == b.base
        && a.signed == b.signed
        && a.elem_width == b.elem_width
        && a.packed == b.packed
        && a.elem_signs == b.elem_signs
        && a.unpacked == b.unpacked
        && (Arc::ptr_eq(&a.members, &b.members) || a.members == b.members)
}

/// The type of the elements or bits `range` of a value of type `t`: only its
/// outermost dimension changes (LRM 7.4.3, 7.4.5).
pub(crate) fn slice_ty(t: &Ty, range: (i64, i64)) -> Ty {
    let mut s = t.clone();
    if let Some(first) = s.unpacked.first_mut() {
        *first = range;
        if s.unpacked.len() <= s.name_dims as usize {
            s.name = None;
            s.name_dims = 0;
        }
        return s;
    }
    let elem = select_elem(t);
    match s.packed.first_mut() {
        Some(first) if elem.width() > 1 || !elem.members.is_empty() => *first = range,
        _ => {
            s = Ty::simple(elem.base, 1, false);
            s.packed.push(range);
        }
    }
    s.name = None;
    s.signed = false;
    s
}

/// Element type selected by one index: the next unpacked dimension, or the
/// next packed one.
pub(crate) fn select_elem(t: &Ty) -> Ty {
    let mut e = t.clone();
    e.name = None;
    if !e.unpacked.is_empty() {
        if e.unpacked.len() > e.name_dims as usize {
            e.name.clone_from(&t.name);
        } else {
            e.name_dims = 0;
        }
        e.unpacked.remove(0);
        return e;
    }
    if e.is_string() {
        return Ty::simple(Base::Byte, 8, true);
    }
    if !e.packed.is_empty() {
        e.packed.remove(0);
        e.elem_name = None;
        e.signed = e.elem_signs & 1 != 0;
        e.elem_signs >>= 1;
        e.enum_values = Arc::default();
        if e.packed.is_empty() && e.members.is_empty() {
            let base = match e.base {
                Base::Bit | Base::Reg => e.base,
                _ => Base::Logic,
            };
            return Ty::simple(base, e.elem_width, e.signed);
        }
        return e;
    }
    let base = if t.four_state { Base::Logic } else { Base::Bit };
    Ty::simple(base, 1, false)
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

/// `flow` after the block or labeled statement `s`, which a `disable` of its
/// name ends.
fn left(flow: Flow, s: &SyntaxNode) -> Flow {
    match flow {
        Flow::Leave(name) if ast::name_of(s).as_ref() == Some(&name) => Flow::Next,
        flow => flow,
    }
}

/// Items of an assignment pattern: `key: value` pairs keep the key
/// expression, which names a member or gives an index.
#[derive(Default)]
pub(crate) struct PatternItems {
    pub(crate) positional: Vec<SyntaxNode>,
    pub(crate) keyed: Vec<(SyntaxNode, SyntaxNode)>,
    pub(crate) rest: Rest,
}

impl Rest {
    pub(crate) fn is_empty(&self) -> bool {
        self.typed.is_empty() && self.default.is_none()
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &SyntaxNode> {
        self.typed.iter().map(|(_, x)| x).chain(&self.default)
    }
}

/// What a pattern gives the elements and members that no item names.
#[derive(Default)]
pub(crate) struct Rest {
    /// The values of type keys.
    pub(crate) typed: Vec<(Ty, SyntaxNode)>,
    pub(crate) default: Option<SyntaxNode>,
}

enum Flow {
    Next,
    Break,
    Continue,
    /// `disable` of a named block or of the function.
    Leave(String),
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

pub(crate) fn real_of(v: Value) -> Option<f64> {
    match v {
        Value::Real(r) => Some(r),
        Value::Logic(l) => Some(to_f64(l)),
        Value::Str(_) | Value::Array(_) => None,
    }
}

fn real_op(op: SyntaxKind, x: f64, y: f64) -> Option<f64> {
    use SyntaxKind::*;
    Some(match op {
        Plus | PlusEq => x + y,
        Minus | MinusEq => x - y,
        Star | StarEq => x * y,
        Slash | SlashEq => x / y,
        StarStar => x.powf(y),
        _ => return None,
    })
}

/// A real value rounded to an integer, away from zero when it lies halfway
/// (LRM 6.12.1).
pub(crate) fn real_bits(r: f64, shape: Shape) -> LogicVec {
    let width = shape.width.max(1);
    let r = r.round();
    if !r.is_finite() {
        return LogicVec::xs(width).with_signed(shape.signed);
    }
    let bits = r.abs().to_bits();
    let mantissa = BigUint::from(bits & ((1 << 52) - 1) | 1 << 52);
    let shift = (bits >> 52) as i32 - 1075;
    let value = match shift < 0 {
        true => mantissa >> shift.unsigned_abs(),
        false => mantissa << shift.unsigned_abs(),
    };
    let v = LogicVec::from_biguint(width, &value, shape.signed);
    if r < 0.0 {
        v.neg()
    } else {
        v
    }
}

/// A comparison or logical operation on values that are not all integral.
fn relate(op: SyntaxKind, va: Value, vb: Value) -> Option<LogicVec> {
    use SyntaxKind::*;
    let logical = matches!(op, AmpAmp | PipePipe | Arrow | DoubleArrow);
    if let (Value::Array(_), Value::Array(_), false) = (&va, &vb, logical) {
        let (x, y) = (flatten(&va)?, flatten(&vb)?);
        return match op {
            EqEq => Some(x.logic_eq(&y)),
            BangEq => Some(x.logic_ne(&y)),
            EqEqEq => Some(x.case_eq(&y)),
            BangEqEq => Some(x.case_ne(&y)),
            _ => None,
        };
    }
    if logical {
        let (x, y) = (truth(&va), truth(&vb));
        return Some(bool_vec(match op {
            AmpAmp => and3(x, y),
            PipePipe => or3(x, y),
            Arrow => or3(x.map(|x| !x), y),
            _ => x.zip(y).map(|(x, y)| x == y),
        }));
    }
    let order = match (va, vb) {
        (Value::Str(x), Value::Str(y)) => x.as_bytes().partial_cmp(y.as_bytes()),
        (x, y) => real_of(x)?.partial_cmp(&real_of(y)?),
    };
    Some(bool_vec(Some(match op {
        EqEq | EqEqEq => order == Some(Ordering::Equal),
        BangEq | BangEqEq => order != Some(Ordering::Equal),
        Lt => order == Some(Ordering::Less),
        Le => matches!(order, Some(Ordering::Less | Ordering::Equal)),
        Gt => order == Some(Ordering::Greater),
        Ge => matches!(order, Some(Ordering::Greater | Ordering::Equal)),
        _ => return None,
    })))
}

pub(crate) enum RealFunction {
    One(fn(f64) -> f64),
    Two(fn(f64, f64) -> f64),
    Bits(fn(u64) -> f64),
}

/// The system functions with a real result (LRM 20.5, 20.8.2).
pub(crate) fn real_function(name: &str) -> Option<RealFunction> {
    use RealFunction::*;
    Some(match name {
        "$itor" => One(|x| x),
        "$ln" => One(f64::ln),
        "$log10" => One(f64::log10),
        "$exp" => One(f64::exp),
        "$sqrt" => One(f64::sqrt),
        "$floor" => One(f64::floor),
        "$ceil" => One(f64::ceil),
        "$sin" => One(f64::sin),
        "$cos" => One(f64::cos),
        "$tan" => One(f64::tan),
        "$asin" => One(f64::asin),
        "$acos" => One(f64::acos),
        "$atan" => One(f64::atan),
        "$sinh" => One(f64::sinh),
        "$cosh" => One(f64::cosh),
        "$tanh" => One(f64::tanh),
        "$asinh" => One(f64::asinh),
        "$acosh" => One(f64::acosh),
        "$atanh" => One(f64::atanh),
        "$pow" => Two(f64::powf),
        "$atan2" => Two(f64::atan2),
        "$hypot" => Two(f64::hypot),
        "$bitstoreal" => Bits(f64::from_bits),
        "$bitstoshortreal" => Bits(|b| f64::from(f32::from_bits(b as u32))),
        _ => return None,
    })
}

/// Whether a value of the type is a vector of bits.
fn has_bits(t: &Ty) -> bool {
    t.is_integral() && t.unpacked.is_empty()
}

/// Whether a data type names one that may not be a vector of bits.
fn may_be_nonintegral(dt: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    dt.kind() == DataType
        && (ast::child(dt, TypeName).is_some()
            || matches!(
                ast::first_token(dt).map(|t| t.kind()),
                Some(KwReal | KwRealtime | KwShortreal | KwString | KwType)
            ))
}

pub(crate) fn string_ty() -> Ty {
    Ty::simple(Base::String, 0, false)
}

/// The character at a position of a string, 0 outside it (LRM 6.16).
pub(crate) fn char_bits(s: &str, at: i64) -> LogicVec {
    let byte = usize::try_from(at).ok().and_then(|i| s.as_bytes().get(i));
    LogicVec::from_u64(8, byte.copied().unwrap_or(0).into(), true)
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
