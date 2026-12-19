// SPDX-License-Identifier: Apache-2.0
//! Cells with constant inputs, computed instead of written, so a recursive
//! function stops where its arguments become constant.

use verilox_const::{Bit, LogicVec};

use super::{konst, Sig, ONE, ZERO};

fn value(s: &Sig, signed: bool) -> Option<LogicVec> {
    let bits: Option<Vec<Bit>> = s
        .iter()
        .map(|b| match *b {
            ZERO => Some(Bit::Zero),
            ONE => Some(Bit::One),
            _ => None,
        })
        .collect();
    Some(LogicVec::from_bits(&bits?).with_signed(signed))
}

fn param(params: &[(&str, u32)], name: &str) -> bool {
    params.iter().any(|&(n, v)| n == name && v != 0)
}

fn port<'a>(ports: &[(&str, &'a Sig)], name: &str) -> Option<&'a Sig> {
    ports.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

fn fit(v: &LogicVec, y: u32) -> Sig {
    konst(&v.resize(y))
}

/// The output of a cell when its inputs decide it, following the RTLIL
/// semantics of each cell type.
pub(super) fn fold(
    ty: &str,
    params: &[(&str, u32)],
    ports: &[(&str, &Sig)],
    y: u32,
) -> Option<Sig> {
    let a_signed = param(params, "A_SIGNED");
    let b_signed = param(params, "B_SIGNED");
    if ty == "$mux" {
        let s = port(ports, "S")?;
        return match s.as_slice() {
            [ZERO] => port(ports, "A").cloned(),
            [ONE] => port(ports, "B").cloned(),
            _ => None,
        };
    }
    let a_sig = port(ports, "A")?;
    if let Some(shifted) = shift_by_constant(ty, a_sig, port(ports, "B"), a_signed, y) {
        return Some(shifted);
    }
    let a = value(a_sig, a_signed)?;
    let b = match port(ports, "B") {
        Some(s) => Some(value(s, b_signed)?),
        None => None,
    };
    let both = a_signed && b_signed;
    let wide = |b: &LogicVec| a.width().max(b.width()).max(y);
    let arith = |f: fn(&LogicVec, &LogicVec) -> LogicVec, b: &LogicVec| {
        let w = wide(b);
        let x = a.clone().with_signed(both).resize(w);
        let z = b.clone().with_signed(both).resize(w);
        fit(&f(&x, &z), y)
    };
    let compare = |f: fn(&LogicVec, &LogicVec) -> LogicVec, b: &LogicVec| {
        let w = a.width().max(b.width());
        let x = a.clone().with_signed(both).resize(w);
        let z = b.clone().with_signed(both).resize(w);
        fit(&f(&x, &z).with_signed(false), y)
    };
    let bit = |v: LogicVec| fit(&v.with_signed(false), y);
    Some(match (ty, &b) {
        ("$add", Some(b)) => arith(LogicVec::add, b),
        ("$sub", Some(b)) => arith(LogicVec::sub, b),
        ("$mul", Some(b)) => arith(LogicVec::mul, b),
        ("$and", Some(b)) => arith(LogicVec::and, b),
        ("$or", Some(b)) => arith(LogicVec::or, b),
        ("$xor", Some(b)) => arith(LogicVec::xor, b),
        ("$xnor", Some(b)) => arith(LogicVec::xnor, b),
        ("$eq", Some(b)) | ("$eqx", Some(b)) => compare(LogicVec::logic_eq, b),
        ("$ne", Some(b)) | ("$nex", Some(b)) => compare(LogicVec::logic_ne, b),
        ("$lt", Some(b)) => compare(LogicVec::lt, b),
        ("$le", Some(b)) => compare(LogicVec::le, b),
        ("$gt", Some(b)) => compare(LogicVec::gt, b),
        ("$ge", Some(b)) => compare(LogicVec::ge, b),
        ("$logic_and", Some(b)) => bit(a.logical_and(b)),
        ("$logic_or", Some(b)) => bit(a.logical_or(b)),
        ("$logic_not", None) => bit(a.logical_not()),
        ("$reduce_and", None) => bit(a.reduce_and()),
        ("$reduce_or", None) | ("$reduce_bool", None) => bit(a.reduce_or()),
        ("$reduce_xor", None) => bit(a.reduce_xor()),
        ("$reduce_xnor", None) => bit(a.reduce_xnor()),
        ("$not", None) => fit(&a.resize(y).not(), y),
        ("$neg", None) => fit(&a.resize(y).neg(), y),
        ("$pos", None) => fit(&a, y),
        _ => return None,
    })
}

/// `$shl`, `$shr`, `$sshl` and `$sshr` by a constant amount move bits.
fn shift_by_constant(ty: &str, a: &Sig, b: Option<&Sig>, signed: bool, y: u32) -> Option<Sig> {
    if !matches!(ty, "$shl" | "$shr" | "$sshl" | "$sshr") {
        return None;
    }
    let k = value(b?, false)?.to_u64()?;
    let y = y as usize;
    let fill = match a.last() {
        Some(&top) if signed => top,
        _ => ZERO,
    };
    let at = |i: usize| a.get(i).copied().unwrap_or(fill);
    let k = usize::try_from(k).unwrap_or(usize::MAX);
    Some(match ty {
        "$shl" | "$sshl" => (0..y)
            .map(|i| if i < k { ZERO } else { at(i - k) })
            .collect(),
        _ => {
            // A logical shift right of a signed operand still extends it to
            // the output width first.
            let wide: Sig = (0..y.max(a.len())).map(at).collect();
            let out = if ty == "$sshr" && signed { fill } else { ZERO };
            (0..y)
                .map(|i| match i.checked_add(k) {
                    Some(j) if j < wide.len() => wide[j],
                    _ => out,
                })
                .collect()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtlil::B;

    #[test]
    fn constant_inputs_compute_the_output() {
        let a = vec![ONE, ZERO, ONE];
        let b = vec![ONE, ONE, ZERO];
        let params = [("A_SIGNED", 0), ("B_SIGNED", 0)];
        let sum = fold("$add", &params, &[("A", &a), ("B", &b)], 4);
        assert_eq!(sum, Some(vec![ZERO, ZERO, ZERO, ONE]));
        let eq = fold("$eq", &params, &[("A", &a), ("B", &b)], 1);
        assert_eq!(eq, Some(vec![ZERO]));
    }

    #[test]
    fn shift_by_constant_moves_unknown_bits() {
        let a = vec![B::W(0, 0), B::W(0, 1), B::W(0, 2)];
        let k = vec![ONE];
        let r = fold("$shr", &[], &[("A", &a), ("B", &k)], 3);
        assert_eq!(r, Some(vec![B::W(0, 1), B::W(0, 2), ZERO]));
    }
}
