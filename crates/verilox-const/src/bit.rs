// SPDX-License-Identifier: Apache-2.0
use std::ops::Not;

/// One 4-state bit value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Bit {
    /// Logic 0.
    Zero,
    /// Logic 1.
    One,
    /// Unknown value.
    X,
    /// High impedance.
    Z,
}

impl Bit {
    /// Returns true for 0 and 1.
    pub fn is_known(self) -> bool {
        matches!(self, Bit::Zero | Bit::One)
    }

    /// Returns the lowercase digit for this bit: `0`, `1`, `x` or `z`.
    pub fn to_char(self) -> char {
        match self {
            Bit::Zero => '0',
            Bit::One => '1',
            Bit::X => 'x',
            Bit::Z => 'z',
        }
    }

    /// Parses a binary literal digit: `0`, `1`, `x`, `X`, `z`, `Z` or `?` (which means z).
    pub fn from_char(c: char) -> Option<Bit> {
        match c {
            '0' => Some(Bit::Zero),
            '1' => Some(Bit::One),
            'x' | 'X' => Some(Bit::X),
            'z' | 'Z' | '?' => Some(Bit::Z),
            _ => None,
        }
    }

    pub(crate) fn planes(self) -> (bool, bool) {
        match self {
            Bit::Zero => (false, false),
            Bit::One => (true, false),
            Bit::Z => (false, true),
            Bit::X => (true, true),
        }
    }

    pub(crate) fn from_planes(a: bool, b: bool) -> Bit {
        match (a, b) {
            (false, false) => Bit::Zero,
            (true, false) => Bit::One,
            (false, true) => Bit::Z,
            (true, true) => Bit::X,
        }
    }
}

impl From<bool> for Bit {
    fn from(value: bool) -> Bit {
        if value {
            Bit::One
        } else {
            Bit::Zero
        }
    }
}

impl Not for Bit {
    type Output = Bit;

    fn not(self) -> Bit {
        match self {
            Bit::Zero => Bit::One,
            Bit::One => Bit::Zero,
            Bit::X | Bit::Z => Bit::X,
        }
    }
}
