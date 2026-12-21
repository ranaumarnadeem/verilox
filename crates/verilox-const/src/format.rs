// SPDX-License-Identifier: Apache-2.0
use std::fmt;

use crate::logic_vec::LogicVec;
use crate::words;

impl LogicVec {
    /// Bits of hex digit `digit` (counted from the least significant digit) as
    /// `(aval, bval, mask)`, where `mask` covers the bits inside the width.
    fn nibble(&self, digit: u32) -> (u64, u64, u64) {
        let offset = u64::from(digit) * 4;
        let mask = words::low_mask(u64::from(self.width).saturating_sub(offset).min(4));
        (
            words::window(self.aval(), offset) & mask,
            words::window(self.bval(), offset) & mask,
            mask,
        )
    }

    /// Returns the bits most significant first as `0`, `1`, `x` and `z`, one character per bit.
    pub fn to_binary_string(&self) -> String {
        (0..self.width)
            .rev()
            .map(|i| self.get(i).to_char())
            .collect()
    }

    /// Returns the bits most significant first as hex digits, one per 4 bits.
    ///
    /// Following LRM 21.2.1.4, a digit whose bits are all x prints `x` and all z prints `z`;
    /// a digit with some x bits prints `X`, and otherwise a digit with some z bits prints `Z`.
    pub fn to_hex_string(&self) -> String {
        (0..self.width.div_ceil(4))
            .rev()
            .map(|d| {
                let (a, b, mask) = self.nibble(d);
                if b == 0 {
                    char::from_digit(a as u32, 16).unwrap_or('0')
                } else if b == mask && a == mask {
                    'x'
                } else if b == mask && a == 0 {
                    'z'
                } else if a & b != 0 {
                    'X'
                } else {
                    'Z'
                }
            })
            .collect()
    }

    /// Returns the value in decimal, with a leading `-` when signed and negative.
    ///
    /// Following LRM 21.2.1.4, a value with unknown bits prints `x` when all bits are x, `z`
    /// when all bits are z, `X` when some bits are x, and `Z` otherwise.
    pub fn to_decimal_string(&self) -> String {
        if let Some(value) = self.to_bigint() {
            return value.to_string();
        }
        let n = self.aval().len();
        let top = words::top_mask(self.width);
        let (mut all_x, mut all_z, mut any_x) = (true, true, false);
        for (i, (&a, &b)) in self.aval().iter().zip(self.bval()).enumerate() {
            let mask = if i + 1 == n { top } else { u64::MAX };
            let x = a & b & mask;
            let z = !a & b & mask;
            all_x &= x == mask;
            all_z &= z == mask;
            any_x |= x != 0;
        }
        let s = if all_x {
            "x"
        } else if all_z {
            "z"
        } else if any_x {
            "X"
        } else {
            "Z"
        };
        s.to_string()
    }

    fn hex_is_exact(&self) -> bool {
        (0..self.width.div_ceil(4)).all(|d| {
            let (a, b, mask) = self.nibble(d);
            b == 0 || (b == mask && (a == mask || a == 0))
        })
    }
}

/// Formats the value as a sized literal such as `8'hff` or `4'sb10x1`, using hex when every
/// hex digit is fully known, all x or all z, and binary otherwise.
impl fmt::Display for LogicVec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.signed { "s" } else { "" };
        if self.hex_is_exact() {
            write!(f, "{}'{}h{}", self.width, sign, self.to_hex_string())
        } else {
            write!(f, "{}'{}b{}", self.width, sign, self.to_binary_string())
        }
    }
}

impl fmt::Debug for LogicVec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LogicVec({self})")
    }
}
