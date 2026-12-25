// SPDX-License-Identifier: Apache-2.0
use std::fmt;

use crate::bit::Bit;
use crate::logic_vec::LogicVec;
use crate::words;

/// The base of an integer literal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Base {
    /// Base 2, written `'b`.
    Binary,
    /// Base 8, written `'o`.
    Octal,
    /// Base 10, written `'d`.
    Decimal,
    /// Base 16, written `'h`.
    Hex,
}

impl Base {
    /// Returns the base for a base specifier letter (`b`, `o`, `d` or `h`, either case).
    pub fn from_char(c: char) -> Option<Base> {
        match c {
            'b' | 'B' => Some(Base::Binary),
            'o' | 'O' => Some(Base::Octal),
            'd' | 'D' => Some(Base::Decimal),
            'h' | 'H' => Some(Base::Hex),
            _ => None,
        }
    }
}

/// A parsed integer literal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Literal {
    /// The value, with the literal's width and signedness.
    pub value: LogicVec,
    /// True when the digits did not fit the given size and significant bits were dropped:
    /// a discarded bit was 1, or was x or z and differed from the most significant kept bit.
    pub truncated: bool,
}

/// An error in the digits or size of an integer literal.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LiteralError {
    /// The size was zero.
    ZeroSize,
    /// There were no digits.
    NoDigits,
    /// A character is not a digit of the base.
    #[non_exhaustive]
    InvalidDigit {
        /// Byte offset of the character in the digit string.
        offset: usize,
        /// The character.
        ch: char,
    },
    /// A decimal literal has an x, z or `?` digit together with other digits.
    #[non_exhaustive]
    MixedDecimalUnknown {
        /// Byte offset of the first x, z or `?` digit.
        offset: usize,
    },
    /// The size or the value is wider than [`crate::MAX_WIDTH`] bits.
    TooWide,
}

impl fmt::Display for LiteralError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LiteralError::ZeroSize => write!(f, "literal size must be greater than zero"),
            LiteralError::NoDigits => write!(f, "literal has no digits"),
            LiteralError::InvalidDigit { ch, .. } => {
                write!(f, "'{ch}' is not a valid digit for this base")
            }
            LiteralError::MixedDecimalUnknown { .. } => write!(
                f,
                "an x or z digit in a decimal literal must be the only digit"
            ),
            LiteralError::TooWide => {
                write!(f, "literal is wider than {} bits", crate::MAX_WIDTH)
            }
        }
    }
}

impl std::error::Error for LiteralError {}

/// Digits laid out at their natural width, least significant bit first.
struct Raw {
    aval: Vec<u64>,
    bval: Vec<u64>,
    len: u64,
    /// LRM 5.7.1: the leftmost digit decides whether padding is 0, x or z.
    pad: Bit,
    /// Bits after dropping leading known zeros.
    significant: u64,
    /// Known nonzero bits above `aval` were dropped while parsing.
    overflow: bool,
}

#[derive(Clone, Copy)]
enum Digit {
    Value(u32),
    X,
    Z,
}

/// Parses the digits of an integer literal (LRM 5.7.1) after its optional size and base.
///
/// Underscores are ignored. In binary, octal and hex, `x`, `z` and `?` stand for 1, 3 or 4
/// bits; in decimal they are allowed only as the single digit. Without a size the width is
/// the larger of 32 and the bits the value needs. A value narrower than the width is padded
/// with x or z when its leftmost digit is x or z and with 0 otherwise; a wider value is
/// truncated, which [`Literal::truncated`] reports.
pub fn parse_literal(
    size: Option<u32>,
    signed: bool,
    base: Base,
    digits: &str,
) -> Result<Literal, LiteralError> {
    if size == Some(0) {
        return Err(LiteralError::ZeroSize);
    }
    if size.is_some_and(|s| s > crate::MAX_WIDTH) {
        return Err(LiteralError::TooWide);
    }
    let raw = match base {
        Base::Binary => based(digits, 1)?,
        Base::Octal => based(digits, 3)?,
        Base::Hex => based(digits, 4)?,
        Base::Decimal => decimal(digits, true, size)?,
    };
    let (width, truncated) = match size {
        Some(width) => (width, is_truncated(&raw, width)),
        None => (unsized_width(raw.significant.max(32))?, false),
    };
    Ok(Literal {
        value: build(&raw, width, signed),
        truncated,
    })
}

/// Parses a simple decimal number, one with neither size nor base (LRM 5.7.1).
///
/// The value is signed and its width is the larger of 32 and one more than the bits the
/// value needs, so it is never negative. Underscores are ignored.
pub fn parse_decimal(digits: &str) -> Result<Literal, LiteralError> {
    if let Some(value) = small_decimal(digits) {
        let bits = u64::BITS - value.leading_zeros();
        return Ok(Literal {
            value: LogicVec::from_u64((bits + 1).max(32), value, true),
            truncated: false,
        });
    }
    let raw = decimal(digits, false, None)?;
    let width = unsized_width((raw.significant + 1).max(32))?;
    Ok(Literal {
        value: build(&raw, width, true),
        truncated: false,
    })
}

/// The value of up to 18 decimal digits, which always fits.
fn small_decimal(digits: &str) -> Option<u64> {
    let mut count = 0;
    let mut value = 0;
    for b in digits.bytes().filter(|b| *b != b'_') {
        count += 1;
        if count > 18 || !b.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u64::from(b - b'0');
    }
    (count > 0).then_some(value)
}

fn unsized_width(bits: u64) -> Result<u32, LiteralError> {
    u32::try_from(bits)
        .ok()
        .filter(|w| *w <= crate::MAX_WIDTH)
        .ok_or(LiteralError::TooWide)
}

fn based(digits: &str, bits_per_digit: u64) -> Result<Raw, LiteralError> {
    let radix = 1u32 << bits_per_digit;
    let mut values = Vec::with_capacity(digits.len());
    for (offset, ch) in digits.char_indices() {
        let digit = match ch {
            '_' => continue,
            'x' | 'X' => Digit::X,
            'z' | 'Z' | '?' => Digit::Z,
            _ => Digit::Value(
                ch.to_digit(radix)
                    .ok_or(LiteralError::InvalidDigit { offset, ch })?,
            ),
        };
        values.push(digit);
    }
    let Some(&first) = values.first() else {
        return Err(LiteralError::NoDigits);
    };
    let len = values.len() as u64 * bits_per_digit;
    let n = usize::try_from(len.div_ceil(64)).map_err(|_| LiteralError::TooWide)?;
    let mut aval = vec![0; n];
    let mut bval = vec![0; n];
    for (i, digit) in values.iter().rev().enumerate() {
        let offset = i as u64 * bits_per_digit;
        let (a, b) = match *digit {
            Digit::Value(v) => (u64::from(v), 0),
            Digit::X => (u64::MAX, u64::MAX),
            Digit::Z => (0, u64::MAX),
        };
        words::put(&mut aval, offset, bits_per_digit, a);
        words::put(&mut bval, offset, bits_per_digit, b);
    }
    let pad = match first {
        Digit::Value(_) => Bit::Zero,
        Digit::X => Bit::X,
        Digit::Z => Bit::Z,
    };
    let significant = if pad == Bit::Zero {
        let any: Vec<u64> = aval.iter().zip(&bval).map(|(a, b)| a | b).collect();
        words::bit_len(&any)
    } else {
        len
    };
    Ok(Raw {
        aval,
        bval,
        len,
        pad,
        significant,
        overflow: false,
    })
}

/// `value * scale + add`, keeping at most `limit` words and noting in
/// `overflow` whether a nonzero word was dropped.
fn mul_add(value: &mut Vec<u64>, scale: u64, add: u64, limit: Option<usize>, overflow: &mut bool) {
    let mut carry = u128::from(add);
    for w in value.iter_mut() {
        let t = u128::from(*w) * u128::from(scale) + carry;
        *w = t as u64;
        carry = t >> 64;
    }
    if carry != 0 {
        value.push(carry as u64);
    }
    if let Some(l) = limit.filter(|l| value.len() > *l) {
        *overflow |= value[l..].iter().any(|w| *w != 0);
        value.truncate(l);
    }
}

/// Decimal digits. With `keep`, only enough words for that many bits are
/// kept, so a long literal with a small size parses in linear time.
fn decimal(digits: &str, allow_unknown: bool, keep: Option<u32>) -> Result<Raw, LiteralError> {
    const CHUNK: u64 = 10_000_000_000_000_000_000;
    let limit = keep.map(|k| k as usize / 64 + 2);
    let mut overflow = false;
    let mut unknown: Option<(usize, Bit)> = None;
    let mut count = 0usize;
    let mut value = vec![0u64];
    let mut chunk = 0u64;
    let mut scale = 1u64;
    for (offset, ch) in digits.char_indices() {
        if ch == '_' {
            continue;
        }
        count += 1;
        if allow_unknown {
            let bit = match ch {
                'x' | 'X' => Some(Bit::X),
                'z' | 'Z' | '?' => Some(Bit::Z),
                _ => None,
            };
            if let Some(bit) = bit {
                unknown.get_or_insert((offset, bit));
                continue;
            }
        }
        let d = ch
            .to_digit(10)
            .ok_or(LiteralError::InvalidDigit { offset, ch })?;
        chunk = chunk * 10 + u64::from(d);
        scale *= 10;
        if scale == CHUNK {
            mul_add(&mut value, scale, chunk, limit, &mut overflow);
            chunk = 0;
            scale = 1;
        }
    }
    if scale > 1 {
        mul_add(&mut value, scale, chunk, limit, &mut overflow);
    }
    match (unknown, count) {
        (_, 0) => Err(LiteralError::NoDigits),
        (Some((_, bit)), 1) => {
            let (a, b) = bit.planes();
            Ok(Raw {
                aval: vec![u64::from(a)],
                bval: vec![u64::from(b)],
                len: 1,
                pad: bit,
                significant: 1,
                overflow: false,
            })
        }
        (Some((offset, _)), _) => Err(LiteralError::MixedDecimalUnknown { offset }),
        (None, _) => {
            let significant = words::bit_len(&value);
            let bval = vec![0; value.len()];
            Ok(Raw {
                aval: value,
                bval,
                len: significant.max(1),
                pad: Bit::Zero,
                significant,
                overflow,
            })
        }
    }
}

fn is_truncated(raw: &Raw, width: u32) -> bool {
    if raw.overflow {
        return true;
    }
    let width = u64::from(width);
    if raw.len <= width {
        return false;
    }
    let msb_a = words::bit(&raw.aval, width - 1);
    let msb_b = words::bit(&raw.bval, width - 1);
    let mut offset = width;
    while offset < raw.len {
        let len = (raw.len - offset).min(64);
        let mask = words::low_mask(len);
        let a = words::window(&raw.aval, offset) & mask;
        let b = words::window(&raw.bval, offset) & mask;
        let lost_unknown = if msb_b {
            b & (a ^ words::splat(msb_a))
        } else {
            b
        };
        if a & !b != 0 || lost_unknown != 0 {
            return true;
        }
        offset += len;
    }
    false
}

fn build(raw: &Raw, width: u32, signed: bool) -> LogicVec {
    let mut value = LogicVec::fill(width, raw.pad).with_signed(signed);
    let keep = raw.len.min(u64::from(value.width));
    words::copy(value.aval_mut(), 0, &raw.aval, 0, keep);
    words::copy(value.bval_mut(), 0, &raw.bval, 0, keep);
    value
}
