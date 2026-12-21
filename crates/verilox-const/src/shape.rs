// SPDX-License-Identifier: Apache-2.0
use crate::logic_vec::LogicVec;
use crate::words;

impl LogicVec {
    /// The shift amount read as unsigned (LRM 11.4.10), saturating at `u64::MAX`.
    fn shift_amount(&self) -> Option<u64> {
        if !self.is_known() {
            return None;
        }
        let (&first, rest) = self.aval().split_first()?;
        Some(if words::is_zero(rest) {
            first
        } else {
            u64::MAX
        })
    }

    /// Returns the logical left shift `self << amount` (LRM 11.4.10) with the width and
    /// signedness of `self`. The amount is read as unsigned; an x or z bit in it gives all x.
    pub fn shl(&self, amount: &LogicVec) -> LogicVec {
        let Some(n) = amount.shift_amount() else {
            return LogicVec::xs(self.width).with_signed(self.signed);
        };
        if n >= u64::from(self.width) {
            return LogicVec::zeros(self.width).with_signed(self.signed);
        }
        LogicVec::from_planes(
            self.width,
            self.signed,
            words::shl(self.aval(), n),
            words::shl(self.bval(), n),
        )
    }

    /// Returns the logical right shift `self >> amount` (LRM 11.4.10), filling with 0.
    pub fn shr(&self, amount: &LogicVec) -> LogicVec {
        self.shift_right(amount, false)
    }

    /// Returns the arithmetic left shift `self <<< amount` (LRM 11.4.10), which is the same
    /// as [`LogicVec::shl`].
    pub fn ashl(&self, amount: &LogicVec) -> LogicVec {
        self.shl(amount)
    }

    /// Returns the arithmetic right shift `self >>> amount` (LRM 11.4.10), filling with the
    /// sign bit when `self` is signed and with 0 otherwise.
    pub fn ashr(&self, amount: &LogicVec) -> LogicVec {
        self.shift_right(amount, self.signed)
    }

    fn shift_right(&self, amount: &LogicVec, arithmetic: bool) -> LogicVec {
        let Some(n) = amount.shift_amount() else {
            return LogicVec::xs(self.width).with_signed(self.signed);
        };
        let (fa, fb) = if arithmetic {
            self.fill_words()
        } else {
            (0, 0)
        };
        if n >= u64::from(self.width) {
            let count = self.aval().len();
            return LogicVec::from_planes(
                self.width,
                self.signed,
                vec![fa; count],
                vec![fb; count],
            );
        }
        let shift = |plane: &[u64], fill: u64| {
            let mut ext = plane.to_vec();
            if let Some(w) = ext.last_mut() {
                *w |= fill & !words::top_mask(self.width);
            }
            words::shr(&ext, n, fill)
        };
        LogicVec::from_planes(
            self.width,
            self.signed,
            shift(self.aval(), fa),
            shift(self.bval(), fb),
        )
    }

    /// Returns the unsigned concatenation `{parts[0], parts[1], ...}` (LRM 11.4.12), with
    /// the first part most significant.
    ///
    /// Returns `None` when `parts` is empty or the total width exceeds `u32::MAX`.
    pub fn concat(parts: &[LogicVec]) -> Option<LogicVec> {
        let total = parts
            .iter()
            .try_fold(0u64, |sum, p| sum.checked_add(u64::from(p.width)))?;
        let width = u32::try_from(total).ok()?;
        if width == 0 || width > crate::MAX_WIDTH {
            return None;
        }
        let n = words::word_count(width);
        let mut aval = vec![0; n];
        let mut bval = vec![0; n];
        let mut offset = 0u64;
        for part in parts.iter().rev() {
            let len = u64::from(part.width);
            words::copy(&mut aval, offset, part.aval(), 0, len);
            words::copy(&mut bval, offset, part.bval(), 0, len);
            offset += len;
        }
        Some(LogicVec::from_planes(width, false, aval, bval))
    }

    /// Returns the unsigned replication `{count{self}}` (LRM 11.4.12.1).
    ///
    /// Returns `None` when `count` is 0 or the total width exceeds `u32::MAX`.
    pub fn replicate(&self, count: u32) -> Option<LogicVec> {
        let len = u64::from(self.width);
        let width = u32::try_from(len * u64::from(count)).ok()?;
        if width == 0 || width > crate::MAX_WIDTH {
            return None;
        }
        let n = words::word_count(width);
        let mut aval = vec![0; n];
        let mut bval = vec![0; n];
        for k in 0..u64::from(count) {
            words::copy(&mut aval, k * len, self.aval(), 0, len);
            words::copy(&mut bval, k * len, self.bval(), 0, len);
        }
        Some(LogicVec::from_planes(width, false, aval, bval))
    }

    /// Returns the unsigned part select of `width` bits starting at bit `lsb` (LRM 11.5.1),
    /// with bits numbered from 0 at the least significant end.
    ///
    /// Bits outside `self` read as x, and an unknown `lsb` (`None`) gives all x.
    pub fn part_select(&self, lsb: Option<i64>, width: u32) -> LogicVec {
        let width = width.max(1);
        let mut out = LogicVec::xs(width);
        let Some(lsb) = lsb else {
            return out;
        };
        let lo = i128::from(lsb).max(0);
        let hi = (i128::from(lsb) + i128::from(width)).min(i128::from(self.width));
        if lo >= hi {
            return out;
        }
        let (Ok(src), Ok(dst), Ok(len)) = (
            u64::try_from(lo),
            u64::try_from(lo - i128::from(lsb)),
            u64::try_from(hi - lo),
        ) else {
            return out;
        };
        words::copy(out.aval_mut(), dst, self.aval(), src, len);
        words::copy(out.bval_mut(), dst, self.bval(), src, len);
        out
    }

    /// Returns the unsigned 1-bit select of bit `index` (LRM 11.5.1); x when the index is
    /// out of range or unknown (`None`).
    pub fn bit_select(&self, index: Option<i64>) -> LogicVec {
        self.part_select(index, 1)
    }

    /// Returns `cond ? a : b` (LRM 11.4.11).
    ///
    /// When `cond` is neither true nor false, the operands are merged bit by bit: equal known
    /// bits are kept and every other bit becomes x. The result is signed only when both
    /// operands are signed.
    pub fn conditional(cond: &LogicVec, a: &LogicVec, b: &LogicVec) -> LogicVec {
        let width = a.width.max(b.width);
        let signed = a.signed && b.signed;
        match cond.to_bool() {
            Some(true) => a.resize(width).with_signed(signed),
            Some(false) => b.resize(width).with_signed(signed),
            None => {
                let a = a.extended(width);
                let b = b.extended(width);
                let (aval, bval) = a
                    .aval()
                    .iter()
                    .zip(a.bval())
                    .zip(b.aval().iter().zip(b.bval()))
                    .map(|((&a1, &b1), (&a2, &b2))| {
                        let unknown = b1 | b2 | (a1 ^ a2);
                        (a1 | unknown, unknown)
                    })
                    .unzip();
                LogicVec::from_planes(width, signed, aval, bval)
            }
        }
    }
}
