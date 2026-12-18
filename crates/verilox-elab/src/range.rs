// SPDX-License-Identifier: Apache-2.0
use crate::ir::{BinaryOp, Expr, ExprKind};

/// Evenly spaced values that include all an expression can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    /// Lowest value.
    pub min: i64,
    /// Highest value.
    pub max: i64,
    /// 0 for a single value.
    step: i64,
}

impl Range {
    /// The values of `e` evaluated on its own.
    pub fn of(e: &Expr) -> Range {
        in_context(e, e.width, e.signed)
    }

    /// The values from `lo` to `hi`, in order.
    pub fn within(&self, lo: i64, hi: i64) -> impl DoubleEndedIterator<Item = i64> {
        let step = self.step.max(1);
        let skipped = lo.saturating_sub(self.min).max(0);
        let first = skipped / step + i64::from(skipped % step > 0);
        let last = hi.min(self.max).saturating_sub(self.min).div_euclid(step);
        let min = self.min;
        (first..=last).map(move |i| min + i * step)
    }
}

/// All values of `width` bits.
fn all(width: u32, signed: bool) -> Range {
    let top = 1i64 << (width.min(62) - u32::from(signed && width > 0));
    Range {
        min: if signed { -top } else { 0 },
        max: top - 1,
        step: 1,
    }
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// The values of `e` as an operand of an expression of `width` bits and
/// signedness `signed`, which its own operators are evaluated at (LRM 11.6.1).
fn in_context(e: &Expr, width: u32, signed: bool) -> Range {
    let any = all(width, signed);
    let leaf = all(e.width, signed && e.signed);
    let sub = |x: &Expr| in_context(x, width, signed);
    let known = |min: Option<i64>, max: Option<i64>, step: i64| match (min, max) {
        (Some(min), Some(max)) if max <= any.max => Range { min, max, step },
        _ => any,
    };
    match &e.kind {
        ExprKind::Const(v) => match v.clone().with_signed(signed && e.signed).to_i64() {
            Some(v) => Range {
                min: v,
                max: v,
                step: 0,
            },
            None => leaf,
        },
        ExprKind::Binary(op, a, b) => {
            let a = match op {
                BinaryOp::Add | BinaryOp::Mul | BinaryOp::Mod | BinaryOp::And | BinaryOp::Shl => {
                    sub(a)
                }
                _ if e.width == 1 => return leaf,
                _ => return any,
            };
            let b = match op {
                BinaryOp::Shl => Range::of(b),
                _ => sub(b),
            };
            if a.min < 0 || b.min < 0 {
                return any;
            }
            match op {
                BinaryOp::Add => known(
                    a.min.checked_add(b.min),
                    a.max.checked_add(b.max),
                    gcd(a.step, b.step),
                ),
                BinaryOp::Mul => {
                    let steps = [(a.min, b.step), (b.min, a.step), (a.step, b.step)];
                    let step = steps.map(|(x, y)| x.checked_mul(y));
                    match step {
                        [Some(x), Some(y), Some(z)] => known(
                            a.min.checked_mul(b.min),
                            a.max.checked_mul(b.max),
                            gcd(gcd(x, y), z),
                        ),
                        _ => any,
                    }
                }
                BinaryOp::Shl if b.step == 0 && b.max < 62 => {
                    let by = |v: i64| v.checked_mul(1 << b.max);
                    known(by(a.min), by(a.max), by(a.step).unwrap_or(1))
                }
                BinaryOp::Mod if b.step == 0 && b.max > 0 => match a.max < b.max {
                    true => a,
                    false => known(Some(0), Some(b.max - 1), 1),
                },
                BinaryOp::And => {
                    let unit = |r: Range| match (r.step, r.max) {
                        (0, v) if v > 0 => v & v.wrapping_neg(),
                        _ => 1,
                    };
                    known(Some(0), Some(a.max.min(b.max)), unit(a).max(unit(b)))
                }
                _ => any,
            }
        }
        ExprKind::Cond(_, a, b) => {
            let (a, b) = (sub(a), sub(b));
            let apart = a.min.abs_diff(b.min);
            Range {
                min: a.min.min(b.min),
                max: a.max.max(b.max),
                step: gcd(gcd(a.step, b.step), i64::try_from(apart).unwrap_or(1)),
            }
        }
        ExprKind::Concat(parts) if e.width <= 62 => {
            let mut sum = Range {
                min: 0,
                max: 0,
                step: 0,
            };
            for p in parts {
                let v = match in_context(p, p.width, false) {
                    v if v.min < 0 => all(p.width, false),
                    v => v,
                };
                let shift = 1i64 << p.width.min(62);
                let shifted = |x: i64| x.checked_mul(shift);
                match (shifted(sum.min), shifted(sum.max), shifted(sum.step)) {
                    (Some(min), Some(max), Some(step)) => {
                        sum = Range {
                            min: min + v.min,
                            max: max + v.max,
                            step: gcd(step, v.step),
                        }
                    }
                    _ => return leaf,
                }
            }
            match sum.max <= leaf.max {
                true => sum,
                false => leaf,
            }
        }
        ExprKind::Call(name, args) if name == "$signed" || name == "$unsigned" => {
            match args.first().map(Range::of) {
                Some(v) if v.min >= 0 && v.max <= leaf.max => v,
                _ => leaf,
            }
        }
        ExprKind::Unary(..) if e.width > 1 => any,
        _ => leaf,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verilox_const::LogicVec;
    use verilox_span::{SourceDb, Span};

    fn expr(kind: ExprKind, width: u32, signed: bool) -> Expr {
        let span = Span::new(SourceDb::new().add("a.sv", ""), 0, 0);
        Expr {
            kind,
            width,
            signed,
            span,
        }
    }

    fn local(width: u32, signed: bool) -> Expr {
        expr(ExprKind::Local("x".into()), width, signed)
    }

    fn number(v: u64, width: u32) -> Expr {
        expr(
            ExprKind::Const(LogicVec::from_u64(width, v, false)),
            width,
            false,
        )
    }

    fn binary(op: BinaryOp, a: Expr, b: Expr) -> Expr {
        let (width, signed) = (a.width.max(b.width), a.signed && b.signed);
        expr(
            ExprKind::Binary(op, Box::new(a), Box::new(b)),
            width,
            signed,
        )
    }

    fn values(e: &Expr) -> Vec<i64> {
        Range::of(e).within(i64::MIN, i64::MAX).collect()
    }

    #[test]
    fn scaled_index_keeps_its_step() {
        let scaled = binary(BinaryOp::Mul, local(2, false), number(8, 32));
        assert_eq!(values(&scaled), [0, 8, 16, 24]);
        let moved = binary(BinaryOp::Add, scaled, number(4, 32));
        assert_eq!(values(&moved), [4, 12, 20, 28]);
        let parts = vec![local(2, false), number(0, 3)];
        assert_eq!(
            values(&expr(ExprKind::Concat(parts), 5, false)),
            [0, 8, 16, 24]
        );
    }

    #[test]
    fn overflow_gives_every_value() {
        let wraps = binary(BinaryOp::Mul, local(2, false), number(3, 3));
        assert_eq!(values(&wraps), [0, 1, 2, 3, 4, 5, 6, 7]);
        let wraps = binary(BinaryOp::Add, local(2, false), number(1, 2));
        assert_eq!(values(&wraps), [0, 1, 2, 3]);
    }

    #[test]
    fn signed_index_has_negative_values() {
        assert_eq!(values(&local(2, true)), [-2, -1, 0, 1]);
        assert_eq!(
            Range::of(&local(4, true)).within(-3, 2).collect::<Vec<_>>(),
            [-3, -2, -1, 0, 1, 2]
        );
    }
}
