// SPDX-License-Identifier: Apache-2.0
use num_bigint::BigUint;

pub(crate) fn word_count(width: u32) -> usize {
    width.div_ceil(64) as usize
}

pub(crate) fn top_mask(width: u32) -> u64 {
    match width % 64 {
        0 => u64::MAX,
        r => (1u64 << r) - 1,
    }
}

pub(crate) fn low_mask(len: u64) -> u64 {
    if len >= 64 {
        u64::MAX
    } else {
        (1u64 << len) - 1
    }
}

pub(crate) fn splat(bit: bool) -> u64 {
    if bit {
        u64::MAX
    } else {
        0
    }
}

pub(crate) fn mask_top(words: &mut [u64], width: u32) {
    if let Some(w) = words.last_mut() {
        *w &= top_mask(width);
    }
}

fn get(words: &[u64], index: u64) -> Option<u64> {
    usize::try_from(index)
        .ok()
        .and_then(|i| words.get(i))
        .copied()
}

pub(crate) fn bit(words: &[u64], index: u64) -> bool {
    get(words, index / 64).is_some_and(|w| (w >> (index % 64)) & 1 == 1)
}

pub(crate) fn is_zero(words: &[u64]) -> bool {
    words.iter().all(|&w| w == 0)
}

pub(crate) fn bit_len(words: &[u64]) -> u64 {
    words
        .iter()
        .enumerate()
        .rev()
        .find(|(_, &w)| w != 0)
        .map_or(0, |(i, &w)| {
            i as u64 * 64 + u64::from(64 - w.leading_zeros())
        })
}

/// The 64 bits starting at bit `offset`, reading zeros past the end.
pub(crate) fn window(words: &[u64], offset: u64) -> u64 {
    let index = offset / 64;
    let shift = offset % 64;
    let lo = get(words, index).unwrap_or(0);
    if shift == 0 {
        return lo;
    }
    let hi = get(words, index + 1).unwrap_or(0);
    (lo >> shift) | (hi << (64 - shift))
}

/// Overwrites `len` (1 to 64) bits starting at bit `offset` with the low bits of `value`.
pub(crate) fn put(words: &mut [u64], offset: u64, len: u64, value: u64) {
    let mask = low_mask(len);
    let value = value & mask;
    let shift = offset % 64;
    let Ok(index) = usize::try_from(offset / 64) else {
        return;
    };
    if let Some(w) = words.get_mut(index) {
        *w = (*w & !(mask << shift)) | (value << shift);
    }
    if shift != 0 && shift + len > 64 {
        if let Some(w) = words.get_mut(index + 1) {
            let back = 64 - shift;
            *w = (*w & !(mask >> back)) | (value >> back);
        }
    }
}

pub(crate) fn copy(dst: &mut [u64], dst_offset: u64, src: &[u64], src_offset: u64, len: u64) {
    let mut done = 0;
    while done < len {
        let n = (len - done).min(64);
        put(dst, dst_offset + done, n, window(src, src_offset + done));
        done += n;
    }
}

pub(crate) fn add(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut carry = false;
    a.iter()
        .zip(b)
        .map(|(&x, &y)| {
            let (s, c1) = x.overflowing_add(y);
            let (s, c2) = s.overflowing_add(u64::from(carry));
            carry = c1 || c2;
            s
        })
        .collect()
}

pub(crate) fn sub(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut borrow = false;
    a.iter()
        .zip(b)
        .map(|(&x, &y)| {
            let (d, b1) = x.overflowing_sub(y);
            let (d, b2) = d.overflowing_sub(u64::from(borrow));
            borrow = b1 || b2;
            d
        })
        .collect()
}

pub(crate) fn neg(a: &[u64]) -> Vec<u64> {
    let mut carry = true;
    a.iter()
        .map(|&x| {
            let (s, c) = (!x).overflowing_add(u64::from(carry));
            carry = c;
            s
        })
        .collect()
}

/// Product truncated to the length of `a`.
pub(crate) fn mul(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut out = vec![0u64; a.len()];
    for (i, &x) in a.iter().enumerate() {
        if x == 0 {
            continue;
        }
        let mut carry: u128 = 0;
        for (o, &y) in out.iter_mut().skip(i).zip(b) {
            let t = u128::from(x) * u128::from(y) + u128::from(*o) + carry;
            *o = t as u64;
            carry = t >> 64;
        }
    }
    out
}

/// Unsigned quotient and remainder, or `None` when `b` is zero.
pub(crate) fn divrem(a: &[u64], b: &[u64]) -> Option<(Vec<u64>, Vec<u64>)> {
    if is_zero(b) {
        return None;
    }
    if let (Some(x), Some(y)) = (single(a), single(b)) {
        return Some((vec![x / y], vec![x % y]));
    }
    let x = to_biguint(a);
    let y = to_biguint(b);
    Some((
        (&x / &y).iter_u64_digits().collect(),
        (&x % &y).iter_u64_digits().collect(),
    ))
}

fn single(words: &[u64]) -> Option<u64> {
    let (first, rest) = words.split_first()?;
    is_zero(rest).then_some(*first)
}

pub(crate) fn to_biguint(words: &[u64]) -> BigUint {
    BigUint::new(
        words
            .iter()
            .flat_map(|&w| [w as u32, (w >> 32) as u32])
            .collect(),
    )
}

pub(crate) fn shl(words: &[u64], amount: u64) -> Vec<u64> {
    let skip = amount / 64;
    let shift = amount % 64;
    (0..words.len() as u64)
        .map(|i| {
            if i < skip {
                return 0;
            }
            let src = i - skip;
            let hi = get(words, src).unwrap_or(0);
            if shift == 0 {
                return hi;
            }
            let lo = if src == 0 {
                0
            } else {
                get(words, src - 1).unwrap_or(0)
            };
            (hi << shift) | (lo >> (64 - shift))
        })
        .collect()
}

/// Right shift reading `fill` past the end; bits above the width must already hold `fill`.
pub(crate) fn shr(words: &[u64], amount: u64, fill: u64) -> Vec<u64> {
    let skip = amount / 64;
    let shift = amount % 64;
    let at = |i: u64| get(words, i).unwrap_or(fill);
    (0..words.len() as u64)
        .map(|i| {
            let lo = at(i + skip);
            if shift == 0 {
                lo
            } else {
                (lo >> shift) | (at(i + skip + 1) << (64 - shift))
            }
        })
        .collect()
}
