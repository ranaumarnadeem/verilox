// SPDX-License-Identifier: Apache-2.0
use std::fmt::Write;

use verilox_elab::{internal, Base, Design, SignalId, Ty};

use crate::node::{signal_name, total_width};

/// Bits `lsb..lsb + width` of a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct SignalBits {
    /// The signal.
    pub signal: SignalId,
    /// Lowest bit.
    pub lsb: u32,
    /// Number of bits; `u32::MAX` for all bits above `lsb`.
    pub width: u32,
}

impl SignalBits {
    /// Bits `lsb..lsb + width` of `signal`.
    pub fn new(signal: SignalId, lsb: u32, width: u32) -> SignalBits {
        SignalBits { signal, lsb, width }
    }

    /// Every bit of `signal`.
    pub fn all(signal: SignalId) -> SignalBits {
        SignalBits::new(signal, 0, u32::MAX)
    }

    /// Finds bits by the text that [`signal_name`] gives them: the path of a
    /// signal, then members and selects, such as `top.u.q[3:0]`,
    /// `top.table[2]` or `top.r.state`.
    pub fn find(design: &Design, text: &str) -> Option<SignalBits> {
        find_bits(design, text, &|path| design.find_signal(path))
    }

    /// The text of the bits; see [`signal_name`].
    pub fn name(&self, design: &Design) -> String {
        signal_name(design, self.signal, self.lsb, self.width)
    }

    pub(crate) fn end(&self) -> u32 {
        self.lsb.saturating_add(self.width)
    }
}

/// [`SignalBits::find`] with signals found by `lookup`.
pub fn find_bits(
    design: &Design,
    text: &str,
    lookup: &dyn Fn(&str) -> Option<SignalId>,
) -> Option<SignalBits> {
    let mut end = text.len();
    loop {
        if let Some(signal) = lookup(&text[..end]) {
            let ty = &design[signal.instance()].signals.get(signal.index())?.ty;
            let (lsb, width) = parse_select(ty, &text[end..])?;
            return Some(SignalBits::new(signal, lsb, width));
        }
        end = text[..end].rfind(['.', '[', '{'])?;
    }
}

fn size_of((left, right): (i64, i64)) -> u32 {
    u32::try_from(left.abs_diff(right).saturating_add(1)).unwrap_or(u32::MAX)
}

/// Appends the member and selects that name bits `lsb..lsb + width` of a
/// value of type `ty`, nothing for all of them. Bits that no select names,
/// such as parts of two array elements, are written as `{high:low}`.
pub(crate) fn write_select(out: &mut String, ty: &Ty, mut lsb: u32, width: u32) {
    let mut size = total_width(ty);
    let ends = |lsb: u32| lsb.saturating_add(width);
    for &(left, right) in ty.unpacked.iter().chain(&ty.packed) {
        if lsb == 0 && width >= size {
            return;
        }
        let Some(element) = size.checked_div(size_of((left, right))).filter(|e| *e > 0) else {
            break;
        };
        let index = |k: u32| match left >= right {
            true => right.saturating_add(i64::from(k)),
            false => right.saturating_sub(i64::from(k)),
        };
        let (first, last) = (lsb / element, ends(lsb).saturating_sub(1) / element);
        if first == last {
            let _ = write!(out, "[{}]", index(first));
            lsb %= element;
            size = element;
        } else if lsb.is_multiple_of(element) && ends(lsb).is_multiple_of(element) {
            let _ = write!(out, "[{}:{}]", index(last), index(first));
            return;
        } else {
            let _ = write!(out, "{{{}:{lsb}}}", ends(lsb) - 1);
            return;
        }
    }
    if lsb == 0 && width >= size {
        return;
    }
    let holds = |m: &&verilox_elab::Member| {
        m.offset <= lsb && ends(lsb) <= m.offset.saturating_add(total_width(&m.ty))
    };
    if let Some(m) = ty
        .members
        .iter()
        .find(holds)
        .filter(|_| ty.base == Base::Struct)
    {
        let _ = write!(out, ".{}", m.name);
        return write_select(out, &m.ty, lsb - m.offset, width);
    }
    let high = ends(lsb).saturating_sub(1);
    let _ = if !ty.members.is_empty() && !internal::is_packed(ty) {
        write!(out, "{{{high}:{lsb}}}")
    } else if width == 1 {
        write!(out, "[{lsb}]")
    } else {
        write!(out, "[{high}:{lsb}]")
    };
}

/// The bits, as lowest bit and width, that members and selects name in a
/// value of type `ty`.
fn parse_select(ty: &Ty, text: &str) -> Option<(u32, u32)> {
    let mut ty = ty;
    let mut dims: Vec<(i64, i64)> = ty.unpacked.iter().chain(&ty.packed).copied().collect();
    dims.reverse();
    let (mut lsb, mut size) = (0u32, total_width(ty));
    let mut rest = text;
    while let Some(open) = rest.chars().next() {
        let tail = &rest[1..];
        if open == '.' {
            let end = tail.find(['.', '[', '{']).unwrap_or(tail.len());
            let m = ty.members.iter().find(|m| m.name == tail[..end])?;
            if !dims.is_empty() {
                return None;
            }
            ty = &m.ty;
            dims.extend(ty.unpacked.iter().chain(&ty.packed).rev());
            lsb = lsb.checked_add(m.offset)?;
            size = total_width(ty);
            rest = &tail[end..];
            continue;
        }
        let (inside, after) = tail.split_once(if open == '[' { ']' } else { '}' })?;
        let (a, b) = inside.split_once(':').unwrap_or((inside, inside));
        let (a, b): (i64, i64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
        let dim = if open == '[' { dims.pop() } else { None };
        let flat = dim.is_none();
        if flat && open == '[' && size == 1 {
            return None;
        }
        let (left, right) = dim.unwrap_or((i64::from(size) - 1, 0));
        let element = size.checked_div(size_of((left, right)))?;
        let place = |i: i64| {
            let inside = left.min(right) <= i && i <= left.max(right);
            inside.then(|| i.abs_diff(right) as u32)
        };
        let (a, b) = (place(a)?, place(b)?);
        let (low, high) = (a.min(b), a.max(b));
        lsb = lsb.checked_add(low.checked_mul(element)?)?;
        size = (high - low + 1).checked_mul(element)?;
        rest = after;
        if (low != high || flat) && !rest.is_empty() {
            return None;
        }
    }
    Some((lsb, size))
}
