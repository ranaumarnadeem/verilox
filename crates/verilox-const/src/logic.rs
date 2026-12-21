// SPDX-License-Identifier: Apache-2.0
use std::cmp::Ordering;

use crate::bit::Bit;
use crate::logic_vec::LogicVec;
use crate::words;

/// Plane words for a result whose bits are 0 where `zero` is set, 1 where `one` is set and x
/// elsewhere.
fn from_masks(zero: u64, one: u64) -> (u64, u64) {
    (!zero, !zero & !one)
}

fn bit_vec(bit: Bit) -> LogicVec {
    LogicVec::fill(1, bit)
}

impl LogicVec {
    fn bitwise(&self, other: &LogicVec, op: impl Fn(u64, u64, u64, u64) -> (u64, u64)) -> LogicVec {
        let width = self.width.max(other.width);
        let signed = self.signed && other.signed;
        let a = self.extended(width);
        let b = other.extended(width);
        let (aval, bval) = a
            .aval()
            .iter()
            .zip(a.bval())
            .zip(b.aval().iter().zip(b.bval()))
            .map(|((&a1, &b1), (&a2, &b2))| op(a1, b1, a2, b2))
            .unzip();
        LogicVec::from_planes(width, signed, aval, bval)
    }

    /// Returns the bitwise AND `self & other` (LRM 11.4.8).
    pub fn and(&self, other: &LogicVec) -> LogicVec {
        self.bitwise(other, |a1, b1, a2, b2| {
            // LRM 11.4.8: 0 dominates, z behaves as x.
            from_masks((!a1 & !b1) | (!a2 & !b2), a1 & !b1 & a2 & !b2)
        })
    }

    /// Returns the bitwise OR `self | other` (LRM 11.4.8).
    pub fn or(&self, other: &LogicVec) -> LogicVec {
        self.bitwise(other, |a1, b1, a2, b2| {
            // LRM 11.4.8: 1 dominates, z behaves as x.
            from_masks(!a1 & !b1 & !a2 & !b2, (a1 & !b1) | (a2 & !b2))
        })
    }

    /// Returns the bitwise XOR `self ^ other` (LRM 11.4.8).
    pub fn xor(&self, other: &LogicVec) -> LogicVec {
        self.bitwise(other, |a1, b1, a2, b2| {
            let unknown = b1 | b2;
            ((a1 ^ a2) | unknown, unknown)
        })
    }

    /// Returns the bitwise XNOR `self ~^ other` (LRM 11.4.8).
    pub fn xnor(&self, other: &LogicVec) -> LogicVec {
        self.bitwise(other, |a1, b1, a2, b2| {
            let unknown = b1 | b2;
            (!(a1 ^ a2) | unknown, unknown)
        })
    }

    /// Returns the bitwise negation `~self` (LRM 11.4.8) with the same width and signedness.
    pub fn not(&self) -> LogicVec {
        let aval = self
            .aval()
            .iter()
            .zip(self.bval())
            .map(|(&a, &b)| !a | b)
            .collect();
        LogicVec::from_planes(self.width, self.signed, aval, self.bval().to_vec())
    }

    fn valid_masks(&self) -> impl Iterator<Item = u64> {
        let n = self.aval().len();
        let top = words::top_mask(self.width);
        (0..n).map(move |i| if i + 1 == n { top } else { u64::MAX })
    }

    fn reduce_and_bit(&self) -> Bit {
        let any_zero = self
            .aval()
            .iter()
            .zip(self.bval())
            .zip(self.valid_masks())
            .any(|((&a, &b), m)| !a & !b & m != 0);
        if any_zero {
            Bit::Zero
        } else if self.is_known() {
            Bit::One
        } else {
            Bit::X
        }
    }

    fn reduce_xor_bit(&self) -> Bit {
        if !self.is_known() {
            return Bit::X;
        }
        let ones: u32 = self.aval().iter().map(|w| w.count_ones()).sum();
        Bit::from(ones % 2 == 1)
    }

    /// Returns the 1-bit reduction `&self` (LRM 11.4.9).
    pub fn reduce_and(&self) -> LogicVec {
        bit_vec(self.reduce_and_bit())
    }

    /// Returns the 1-bit reduction `|self` (LRM 11.4.9).
    pub fn reduce_or(&self) -> LogicVec {
        bit_vec(self.truth())
    }

    /// Returns the 1-bit reduction `^self` (LRM 11.4.9).
    pub fn reduce_xor(&self) -> LogicVec {
        bit_vec(self.reduce_xor_bit())
    }

    /// Returns the 1-bit reduction `~&self` (LRM 11.4.9).
    pub fn reduce_nand(&self) -> LogicVec {
        bit_vec(!self.reduce_and_bit())
    }

    /// Returns the 1-bit reduction `~|self` (LRM 11.4.9).
    pub fn reduce_nor(&self) -> LogicVec {
        bit_vec(!self.truth())
    }

    /// Returns the 1-bit reduction `~^self` (LRM 11.4.9).
    pub fn reduce_xnor(&self) -> LogicVec {
        bit_vec(!self.reduce_xor_bit())
    }

    /// Returns the 1-bit logical AND `self && other` (LRM 11.4.7); x when the result
    /// depends on an unknown operand.
    pub fn logical_and(&self, other: &LogicVec) -> LogicVec {
        bit_vec(match (self.truth(), other.truth()) {
            (Bit::Zero, _) | (_, Bit::Zero) => Bit::Zero,
            (Bit::One, Bit::One) => Bit::One,
            _ => Bit::X,
        })
    }

    /// Returns the 1-bit logical OR `self || other` (LRM 11.4.7); x when the result
    /// depends on an unknown operand.
    pub fn logical_or(&self, other: &LogicVec) -> LogicVec {
        bit_vec(match (self.truth(), other.truth()) {
            (Bit::One, _) | (_, Bit::One) => Bit::One,
            (Bit::Zero, Bit::Zero) => Bit::Zero,
            _ => Bit::X,
        })
    }

    /// Returns the 1-bit logical negation `!self` (LRM 11.4.7); x when `self` is unknown.
    pub fn logical_not(&self) -> LogicVec {
        bit_vec(!self.truth())
    }

    fn compare(&self, other: &LogicVec) -> Option<Ordering> {
        let width = self.width.max(other.width);
        let a = self.extended(width);
        let b = other.extended(width);
        if !a.is_known() || !b.is_known() {
            return None;
        }
        if self.signed && other.signed {
            let (na, nb) = (a.is_negative(), b.is_negative());
            if na != nb {
                return Some(if na {
                    Ordering::Less
                } else {
                    Ordering::Greater
                });
            }
        }
        Some(a.aval().iter().rev().cmp(b.aval().iter().rev()))
    }

    fn relation(&self, other: &LogicVec, test: impl Fn(Ordering) -> bool) -> LogicVec {
        bit_vec(match self.compare(other) {
            Some(ordering) => Bit::from(test(ordering)),
            None => Bit::X,
        })
    }

    /// Returns the 1-bit comparison `self < other` (LRM 11.4.4); signed only when both
    /// operands are signed, x if any operand bit is x or z.
    pub fn lt(&self, other: &LogicVec) -> LogicVec {
        self.relation(other, Ordering::is_lt)
    }

    /// Returns the 1-bit comparison `self <= other` (LRM 11.4.4); signed only when both
    /// operands are signed, x if any operand bit is x or z.
    pub fn le(&self, other: &LogicVec) -> LogicVec {
        self.relation(other, Ordering::is_le)
    }

    /// Returns the 1-bit comparison `self > other` (LRM 11.4.4); signed only when both
    /// operands are signed, x if any operand bit is x or z.
    pub fn gt(&self, other: &LogicVec) -> LogicVec {
        self.relation(other, Ordering::is_gt)
    }

    /// Returns the 1-bit comparison `self >= other` (LRM 11.4.4); signed only when both
    /// operands are signed, x if any operand bit is x or z.
    pub fn ge(&self, other: &LogicVec) -> LogicVec {
        self.relation(other, Ordering::is_ge)
    }

    fn logic_eq_bit(&self, other: &LogicVec) -> Bit {
        let width = self.width.max(other.width);
        let a = self.extended(width);
        let b = other.extended(width);
        let mut unknown = false;
        for ((&a1, &b1), (&a2, &b2)) in a
            .aval()
            .iter()
            .zip(a.bval())
            .zip(b.aval().iter().zip(b.bval()))
        {
            if (a1 ^ a2) & !(b1 | b2) != 0 {
                return Bit::Zero;
            }
            unknown |= (b1 | b2) != 0;
        }
        if unknown {
            Bit::X
        } else {
            Bit::One
        }
    }

    /// Returns the 1-bit logical equality `self == other` (LRM 11.4.5): 0 if some pair of
    /// known bits differs, otherwise x if any bit is x or z, otherwise 1.
    pub fn logic_eq(&self, other: &LogicVec) -> LogicVec {
        bit_vec(self.logic_eq_bit(other))
    }

    /// Returns the 1-bit logical inequality `self != other` (LRM 11.4.5), the negation of
    /// [`LogicVec::logic_eq`].
    pub fn logic_ne(&self, other: &LogicVec) -> LogicVec {
        bit_vec(!self.logic_eq_bit(other))
    }

    fn case_eq_bool(&self, other: &LogicVec) -> bool {
        let width = self.width.max(other.width);
        let a = self.extended(width);
        let b = other.extended(width);
        a.aval() == b.aval() && a.bval() == b.bval()
    }

    /// Returns the 1-bit case equality `self === other` (LRM 11.4.5): 1 when every bit
    /// matches exactly, including x and z, otherwise 0.
    pub fn case_eq(&self, other: &LogicVec) -> LogicVec {
        bit_vec(Bit::from(self.case_eq_bool(other)))
    }

    /// Returns the 1-bit case inequality `self !== other` (LRM 11.4.5).
    pub fn case_ne(&self, other: &LogicVec) -> LogicVec {
        bit_vec(Bit::from(!self.case_eq_bool(other)))
    }

    fn wildcard_eq_bit(&self, other: &LogicVec) -> Bit {
        let width = self.width.max(other.width);
        let a = self.extended(width);
        let b = other.extended(width);
        let mut unknown = false;
        for ((&a1, &b1), (&a2, &b2)) in a
            .aval()
            .iter()
            .zip(a.bval())
            .zip(b.aval().iter().zip(b.bval()))
        {
            // LRM 11.4.6: x and z bits of the right operand match anything.
            let care = !b2;
            if care & !b1 & (a1 ^ a2) != 0 {
                return Bit::Zero;
            }
            unknown |= care & b1 != 0;
        }
        if unknown {
            Bit::X
        } else {
            Bit::One
        }
    }

    /// Returns the 1-bit wildcard equality `self ==? other` (LRM 11.4.6). x and z bits of
    /// `other` are wildcards; x and z bits of `self` compared against known bits give x
    /// unless some known pair differs.
    pub fn wildcard_eq(&self, other: &LogicVec) -> LogicVec {
        bit_vec(self.wildcard_eq_bit(other))
    }

    /// Returns the 1-bit wildcard inequality `self !=? other` (LRM 11.4.6), the negation of
    /// [`LogicVec::wildcard_eq`].
    pub fn wildcard_ne(&self, other: &LogicVec) -> LogicVec {
        bit_vec(!self.wildcard_eq_bit(other))
    }
}
