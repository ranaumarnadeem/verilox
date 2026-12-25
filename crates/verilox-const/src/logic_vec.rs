// SPDX-License-Identifier: Apache-2.0
use std::borrow::Cow;

use num_bigint::{BigInt, BigUint, Sign};

use crate::bit::Bit;
use crate::words;

/// An arbitrary-width vector of 4-state bits with a signedness flag.
///
/// Bits are stored in two planes of 64-bit words, VPI style: 0 is (0, 0), 1 is (1, 0),
/// z is (0, 1) and x is (1, 1). The width is at least 1; a requested width of 0 becomes 1.
/// `==` and hashing compare width, signedness and every bit exactly; the Verilog equality
/// operators are [`LogicVec::logic_eq`], [`LogicVec::case_eq`] and [`LogicVec::wildcard_eq`].
///
/// Binary operators that combine two vectors first extend both operands to the larger
/// width, each according to its own signedness, and produce a signed result only when both
/// operands are signed.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct LogicVec {
    pub(crate) width: u32,
    pub(crate) signed: bool,
    /// The aval words, then as many bval words.
    words: Box<[u64]>,
}

impl LogicVec {
    pub(crate) fn from_planes(
        width: u32,
        signed: bool,
        mut aval: Vec<u64>,
        mut bval: Vec<u64>,
    ) -> LogicVec {
        let width = width.max(1);
        let n = words::word_count(width);
        if n == 1 {
            let first = |plane: &[u64]| plane.first().copied().unwrap_or(0);
            return LogicVec::from_words(width, signed, first(&aval), first(&bval));
        }
        aval.resize(n, 0);
        bval.resize(n, 0);
        words::mask_top(&mut aval, width);
        words::mask_top(&mut bval, width);
        aval.append(&mut bval);
        LogicVec {
            width,
            signed,
            words: aval.into_boxed_slice(),
        }
    }

    /// A vector of 1 to 64 bits, with a single allocation.
    fn from_words(width: u32, signed: bool, aval: u64, bval: u64) -> LogicVec {
        let mask = words::top_mask(width);
        LogicVec {
            width,
            signed,
            words: Box::new([aval & mask, bval & mask]),
        }
    }

    pub(crate) fn aval(&self) -> &[u64] {
        &self.words[..self.words.len() / 2]
    }

    pub(crate) fn bval(&self) -> &[u64] {
        &self.words[self.words.len() / 2..]
    }

    pub(crate) fn aval_mut(&mut self) -> &mut [u64] {
        let n = self.words.len() / 2;
        &mut self.words[..n]
    }

    pub(crate) fn bval_mut(&mut self) -> &mut [u64] {
        let n = self.words.len() / 2;
        &mut self.words[n..]
    }

    /// Returns an unsigned vector of `width` bits that are all `bit`, as in `'0`, `'1`, `'x`
    /// and `'z`.
    pub fn fill(width: u32, bit: Bit) -> LogicVec {
        let (a, b) = bit.planes();
        let n = words::word_count(width.max(1));
        if n == 1 {
            return LogicVec::from_words(width.max(1), false, words::splat(a), words::splat(b));
        }
        LogicVec::from_planes(
            width,
            false,
            vec![words::splat(a); n],
            vec![words::splat(b); n],
        )
    }

    /// Returns an unsigned vector of `width` zero bits.
    pub fn zeros(width: u32) -> LogicVec {
        LogicVec::fill(width, Bit::Zero)
    }

    /// Returns an unsigned vector of `width` one bits.
    pub fn ones(width: u32) -> LogicVec {
        LogicVec::fill(width, Bit::One)
    }

    /// Returns an unsigned vector of `width` x bits.
    pub fn xs(width: u32) -> LogicVec {
        LogicVec::fill(width, Bit::X)
    }

    /// Returns an unsigned vector of `width` z bits.
    pub fn zs(width: u32) -> LogicVec {
        LogicVec::fill(width, Bit::Z)
    }

    /// Returns `value` truncated or zero-extended to `width` bits.
    pub fn from_u64(width: u32, value: u64, signed: bool) -> LogicVec {
        if width <= 64 {
            return LogicVec::from_words(width.max(1), signed, value, 0);
        }
        LogicVec::from_planes(width, signed, vec![value], Vec::new())
    }

    /// Returns `value` in two's complement, truncated or sign-extended to `width` bits.
    pub fn from_i64(width: u32, value: i64, signed: bool) -> LogicVec {
        let n = words::word_count(width.max(1));
        if n == 1 {
            return LogicVec::from_u64(width, value as u64, signed);
        }
        let mut aval = vec![words::splat(value < 0); n];
        if let Some(w) = aval.first_mut() {
            *w = value as u64;
        }
        LogicVec::from_planes(width, signed, aval, Vec::new())
    }

    /// Returns `value` truncated or zero-extended to `width` bits.
    pub fn from_biguint(width: u32, value: &BigUint, signed: bool) -> LogicVec {
        let n = words::word_count(width.max(1));
        LogicVec::from_planes(
            width,
            signed,
            value.iter_u64_digits().take(n).collect(),
            Vec::new(),
        )
    }

    /// Returns an unsigned vector holding `bits`, least significant bit first.
    ///
    /// An empty slice gives a single 0 bit; bits past `u32::MAX` are ignored.
    pub fn from_bits(bits: &[Bit]) -> LogicVec {
        let width = u32::try_from(bits.len()).unwrap_or(u32::MAX);
        let mut v = LogicVec::zeros(width);
        for (i, &bit) in (0..width).zip(bits) {
            v.set(i, bit);
        }
        v
    }

    /// Returns the number of bits.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Returns true when the value is signed.
    pub fn is_signed(&self) -> bool {
        self.signed
    }

    /// Returns bit `index`, counted from the least significant bit; x when out of range.
    pub fn get(&self, index: u32) -> Bit {
        if index >= self.width {
            return Bit::X;
        }
        let i = u64::from(index);
        Bit::from_planes(words::bit(self.aval(), i), words::bit(self.bval(), i))
    }

    /// Sets bit `index`, counted from the least significant bit; does nothing when out of range.
    pub fn set(&mut self, index: u32, bit: Bit) {
        if index >= self.width {
            return;
        }
        let (a, b) = bit.planes();
        let i = u64::from(index);
        words::put(self.aval_mut(), i, 1, u64::from(a));
        words::put(self.bval_mut(), i, 1, u64::from(b));
    }

    /// Returns true when no bit is x or z.
    pub fn is_known(&self) -> bool {
        words::is_zero(self.bval())
    }

    /// Returns the truth value used by conditions and logical operators: true if any bit
    /// is 1, false if all bits are 0, and `None` otherwise.
    pub fn to_bool(&self) -> Option<bool> {
        match self.truth() {
            Bit::One => Some(true),
            Bit::Zero => Some(false),
            Bit::X | Bit::Z => None,
        }
    }

    pub(crate) fn truth(&self) -> Bit {
        if self
            .aval()
            .iter()
            .zip(self.bval())
            .any(|(a, b)| a & !b != 0)
        {
            Bit::One
        } else if self.is_known() {
            Bit::Zero
        } else {
            Bit::X
        }
    }

    pub(crate) fn msb(&self) -> Bit {
        self.get(self.width - 1)
    }

    pub(crate) fn is_negative(&self) -> bool {
        self.signed && self.msb() == Bit::One
    }

    /// Plane words that extend this value past its width.
    pub(crate) fn fill_words(&self) -> (u64, u64) {
        if !self.signed {
            return (0, 0);
        }
        let (a, b) = self.msb().planes();
        (words::splat(a), words::splat(b))
    }

    fn ext_word(&self, plane: &[u64], index: usize, fill: u64) -> u64 {
        match plane.get(index) {
            Some(&w) if index + 1 == plane.len() => w | (fill & !words::top_mask(self.width)),
            Some(&w) => w,
            None => fill,
        }
    }

    /// Returns this value truncated or extended to `width` bits, sign-extending when signed
    /// and zero-extending otherwise. An x or z sign bit extends as itself.
    pub fn resize(&self, width: u32) -> LogicVec {
        let width = width.max(1);
        let n = words::word_count(width);
        let (fa, fb) = self.fill_words();
        if n == 1 {
            let (a, b) = (
                self.ext_word(self.aval(), 0, fa),
                self.ext_word(self.bval(), 0, fb),
            );
            return LogicVec::from_words(width, self.signed, a, b);
        }
        let aval = (0..n).map(|i| self.ext_word(self.aval(), i, fa)).collect();
        let bval = (0..n).map(|i| self.ext_word(self.bval(), i, fb)).collect();
        LogicVec::from_planes(width, self.signed, aval, bval)
    }

    pub(crate) fn extended(&self, width: u32) -> Cow<'_, LogicVec> {
        if width == self.width {
            Cow::Borrowed(self)
        } else {
            Cow::Owned(self.resize(width))
        }
    }

    /// Returns the same bits with the signedness flag set to `signed`.
    pub fn with_signed(mut self, signed: bool) -> LogicVec {
        self.signed = signed;
        self
    }

    /// Returns the value as `u64`, reading it as signed when the vector is signed.
    ///
    /// Returns `None` if any bit is x or z or the value is negative or too large.
    pub fn to_u64(&self) -> Option<u64> {
        if !self.is_known() || self.is_negative() {
            return None;
        }
        let (&first, rest) = self.aval().split_first()?;
        words::is_zero(rest).then_some(first)
    }

    /// Returns the value as `i64`, reading it as signed when the vector is signed.
    ///
    /// Returns `None` if any bit is x or z or the value is out of range.
    pub fn to_i64(&self) -> Option<i64> {
        if !self.is_known() {
            return None;
        }
        let negative = self.is_negative();
        let fill = words::splat(negative);
        let first = self.ext_word(self.aval(), 0, fill) as i64;
        let rest_fits = (1..self.aval().len()).all(|i| self.ext_word(self.aval(), i, fill) == fill);
        (rest_fits && (first < 0) == negative).then_some(first)
    }

    /// Returns the value as a [`BigUint`], reading it as signed when the vector is signed.
    ///
    /// Returns `None` if any bit is x or z or the value is negative.
    pub fn to_biguint(&self) -> Option<BigUint> {
        if !self.is_known() || self.is_negative() {
            return None;
        }
        Some(words::to_biguint(self.aval()))
    }

    /// Returns the value as a [`BigInt`], reading it as signed when the vector is signed.
    ///
    /// Returns `None` if any bit is x or z.
    pub fn to_bigint(&self) -> Option<BigInt> {
        if !self.is_known() {
            return None;
        }
        if self.is_negative() {
            let mut magnitude = words::neg(self.aval());
            words::mask_top(&mut magnitude, self.width);
            Some(BigInt::from_biguint(
                Sign::Minus,
                words::to_biguint(&magnitude),
            ))
        } else {
            Some(BigInt::from_biguint(
                Sign::Plus,
                words::to_biguint(self.aval()),
            ))
        }
    }
}
