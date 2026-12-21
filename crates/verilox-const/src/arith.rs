// SPDX-License-Identifier: Apache-2.0
use crate::bit::Bit;
use crate::logic_vec::LogicVec;
use crate::words;

type Words = Vec<u64>;

impl LogicVec {
    fn arith(
        &self,
        other: &LogicVec,
        op: impl FnOnce(&[u64], &[u64], u32, bool) -> Option<Words>,
    ) -> LogicVec {
        let width = self.width.max(other.width);
        let signed = self.signed && other.signed;
        let a = self.extended(width);
        let b = other.extended(width);
        if a.is_known() && b.is_known() {
            if let Some(aval) = op(a.aval(), b.aval(), width, signed) {
                return LogicVec::from_planes(width, signed, aval, Vec::new());
            }
        }
        LogicVec::xs(width).with_signed(signed)
    }

    /// Returns `self + other` (LRM 11.4.3), wrapping at the result width; all x if any
    /// operand bit is x or z.
    pub fn add(&self, other: &LogicVec) -> LogicVec {
        self.arith(other, |a, b, _, _| Some(words::add(a, b)))
    }

    /// Returns `self - other` (LRM 11.4.3), wrapping at the result width; all x if any
    /// operand bit is x or z.
    pub fn sub(&self, other: &LogicVec) -> LogicVec {
        self.arith(other, |a, b, _, _| Some(words::sub(a, b)))
    }

    /// Returns `self * other` (LRM 11.4.3), wrapping at the result width; all x if any
    /// operand bit is x or z.
    pub fn mul(&self, other: &LogicVec) -> LogicVec {
        self.arith(other, |a, b, _, _| Some(words::mul(a, b)))
    }

    /// Returns `self / other` (LRM 11.4.3), truncating toward zero; all x if any operand
    /// bit is x or z or the divisor is zero.
    pub fn div(&self, other: &LogicVec) -> LogicVec {
        self.arith(other, |a, b, width, signed| {
            divrem(a, b, width, signed).map(|(q, _)| q)
        })
    }

    /// Returns `self % other` (LRM 11.4.3), which takes the sign of `self`; all x if any
    /// operand bit is x or z or the divisor is zero.
    pub fn rem(&self, other: &LogicVec) -> LogicVec {
        self.arith(other, |a, b, width, signed| {
            divrem(a, b, width, signed).map(|(_, r)| r)
        })
    }

    /// Returns `-self` in two's complement at the same width and signedness; all x if any
    /// bit is x or z.
    pub fn neg(&self) -> LogicVec {
        if !self.is_known() {
            return LogicVec::xs(self.width).with_signed(self.signed);
        }
        LogicVec::from_planes(self.width, self.signed, words::neg(self.aval()), Vec::new())
    }

    /// Returns `self ** exponent` (LRM 11.4.3) with the width and signedness of `self`.
    ///
    /// The exponent is self-determined and read as signed only when it is signed. The result
    /// is all x if any operand bit is x or z, or if `self` is zero and the exponent negative.
    pub fn pow(&self, exponent: &LogicVec) -> LogicVec {
        let width = self.width;
        let signed = self.signed;
        if !self.is_known() || !exponent.is_known() {
            return LogicVec::xs(width).with_signed(signed);
        }
        let one = LogicVec::from_u64(width, 1, signed);
        if exponent.is_negative() {
            // LRM 11.4.3 Table 11-4: a negative exponent gives 0 unless the base is 0, 1 or -1.
            let minus_one = signed && self == &LogicVec::ones(width).with_signed(true);
            return if minus_one {
                if exponent.get(0) == Bit::One {
                    self.clone()
                } else {
                    one
                }
            } else if self.aval() == one.aval() {
                one
            } else if words::is_zero(self.aval()) {
                LogicVec::xs(width).with_signed(signed)
            } else {
                LogicVec::zeros(width).with_signed(signed)
            };
        }
        let exp_bits = words::bit_len(exponent.aval());
        let mut result = one.aval().to_vec();
        let mut base = self.aval().to_vec();
        for i in 0..exp_bits {
            if words::bit(exponent.aval(), i) {
                result = words::mul(&result, &base);
            }
            if i + 1 == exp_bits {
                break;
            }
            base = words::mul(&base, &base);
            words::mask_top(&mut base, width);
            // The top exponent bit is still ahead, so a zero power makes the product zero.
            if words::is_zero(&base) {
                result = Vec::new();
                break;
            }
        }
        LogicVec::from_planes(width, signed, result, Vec::new())
    }
}

fn divrem(a: &[u64], b: &[u64], width: u32, signed: bool) -> Option<(Words, Words)> {
    if !signed {
        return words::divrem(a, b);
    }
    let top = u64::from(width - 1);
    let neg_a = words::bit(a, top);
    let neg_b = words::bit(b, top);
    let magnitude = |v: &[u64], negative: bool| {
        let mut m = if negative { words::neg(v) } else { v.to_vec() };
        words::mask_top(&mut m, width);
        m
    };
    let (mut q, mut r) = words::divrem(&magnitude(a, neg_a), &magnitude(b, neg_b))?;
    let n = words::word_count(width);
    q.resize(n, 0);
    r.resize(n, 0);
    if neg_a != neg_b {
        q = words::neg(&q);
    }
    if neg_a {
        r = words::neg(&r);
    }
    Some((q, r))
}
