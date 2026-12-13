// SPDX-License-Identifier: Apache-2.0
//! Operators against a u128 reference model and 4-state bit-level models.

use num_bigint::BigUint;
use proptest::prelude::*;
use verilox_const::{parse_literal, Base, Bit, LogicVec};

#[derive(Clone, Copy, Debug)]
struct Op {
    w: u32,
    v: u128,
    s: bool,
}

fn mask(w: u32) -> u128 {
    if w >= 128 {
        u128::MAX
    } else {
        (1u128 << w) - 1
    }
}

fn sext(v: u128, w: u32) -> i128 {
    let shift = 128 - w;
    ((v << shift) as i128) >> shift
}

fn ext(op: Op, w: u32) -> u128 {
    let v = if op.s { sext(op.v, op.w) as u128 } else { op.v };
    v & mask(w)
}

fn mk(w: u32, v: u128, s: bool) -> LogicVec {
    LogicVec::from_biguint(w, &BigUint::from(v & mask(w)), s)
}

fn lv(op: Op) -> LogicVec {
    mk(op.w, op.v, op.s)
}

fn bit(b: bool) -> LogicVec {
    LogicVec::fill(1, Bit::from(b))
}

fn value_for(w: u32) -> impl Strategy<Value = u128> {
    let m = mask(w);
    prop_oneof![
        4 => any::<u128>(),
        1 => 0u128..4,
        1 => Just(m),
        1 => Just(1u128 << (w - 1)),
        1 => any::<u8>().prop_map(u128::from),
    ]
    .prop_map(move |v| v & m)
}

fn operand() -> impl Strategy<Value = Op> {
    (1u32..=128, any::<bool>())
        .prop_flat_map(|(w, s)| value_for(w).prop_map(move |v| Op { w, v, s }))
}

fn pair() -> impl Strategy<Value = (Op, Op)> {
    prop_oneof![
        (operand(), operand()),
        (1u32..=128, any::<bool>(), any::<bool>()).prop_flat_map(|(w, sa, sb)| {
            (value_for(w), value_for(w))
                .prop_map(move |(a, b)| (Op { w, v: a, s: sa }, Op { w, v: b, s: sb }))
        }),
    ]
}

/// Common width, signedness and both operands extended to that width.
fn common(a: Op, b: Op) -> (u32, bool, u128, u128) {
    let w = a.w.max(b.w);
    (w, a.s && b.s, ext(a, w), ext(b, w))
}

fn any_bit() -> impl Strategy<Value = Bit> {
    prop_oneof![Just(Bit::Zero), Just(Bit::One), Just(Bit::X), Just(Bit::Z)]
}

fn bits(len: std::ops::RangeInclusive<usize>) -> impl Strategy<Value = Vec<Bit>> {
    prop::collection::vec(any_bit(), len)
}

fn bits_pair() -> impl Strategy<Value = (Vec<Bit>, Vec<Bit>)> {
    (1usize..=200).prop_flat_map(|n| (bits(n..=n), bits(n..=n)))
}

fn bits_of(v: &LogicVec) -> Vec<Bit> {
    (0..v.width()).map(|i| v.get(i)).collect()
}

fn and_bit(a: Bit, b: Bit) -> Bit {
    match (a, b) {
        (Bit::Zero, _) | (_, Bit::Zero) => Bit::Zero,
        (Bit::One, Bit::One) => Bit::One,
        _ => Bit::X,
    }
}

fn or_bit(a: Bit, b: Bit) -> Bit {
    !and_bit(!a, !b)
}

fn xor_bit(a: Bit, b: Bit) -> Bit {
    match (a, b) {
        (Bit::Zero, Bit::Zero) | (Bit::One, Bit::One) => Bit::Zero,
        (Bit::Zero, Bit::One) | (Bit::One, Bit::Zero) => Bit::One,
        _ => Bit::X,
    }
}

proptest! {
    #[test]
    fn add_sub_mul_match_reference((a, b) in pair()) {
        let (w, s, x, y) = common(a, b);
        prop_assert_eq!(lv(a).add(&lv(b)), mk(w, x.wrapping_add(y), s));
        prop_assert_eq!(lv(a).sub(&lv(b)), mk(w, x.wrapping_sub(y), s));
        prop_assert_eq!(lv(a).mul(&lv(b)), mk(w, x.wrapping_mul(y), s));
    }

    #[test]
    fn div_rem_match_reference((a, b) in pair()) {
        let (w, s, x, y) = common(a, b);
        let (q, r) = if y == 0 {
            (LogicVec::xs(w).with_signed(s), LogicVec::xs(w).with_signed(s))
        } else if s {
            let (xi, yi) = (sext(x, w), sext(y, w));
            (mk(w, xi.wrapping_div(yi) as u128, s), mk(w, xi.wrapping_rem(yi) as u128, s))
        } else {
            (mk(w, x / y, s), mk(w, x % y, s))
        };
        prop_assert_eq!(lv(a).div(&lv(b)), q);
        prop_assert_eq!(lv(a).rem(&lv(b)), r);
    }

    #[test]
    fn neg_matches_reference(a in operand()) {
        prop_assert_eq!(lv(a).neg(), mk(a.w, a.v.wrapping_neg(), a.s));
    }

    #[test]
    fn pow_matches_reference(a in operand(), e in (1u32..=12, any::<bool>(), any::<u16>())) {
        let (ew, es, ev) = e;
        let ev = u128::from(ev) & mask(ew);
        let exp = mk(ew, ev, es);
        let w = a.w;
        let negative = es && sext(ev, ew) < 0;
        let expected = if negative {
            let minus_one = a.s && a.v == mask(w);
            if minus_one {
                mk(w, if ev & 1 == 1 { mask(w) } else { 1 }, a.s)
            } else if a.v == 1 {
                mk(w, 1, a.s)
            } else if a.v == 0 {
                LogicVec::xs(w).with_signed(a.s)
            } else {
                mk(w, 0, a.s)
            }
        } else {
            let mut result = 1u128;
            let mut base = a.v;
            let mut k = ev;
            while k > 0 {
                if k & 1 == 1 {
                    result = result.wrapping_mul(base) & mask(w);
                }
                base = base.wrapping_mul(base) & mask(w);
                k >>= 1;
            }
            mk(w, result, a.s)
        };
        prop_assert_eq!(lv(a).pow(&exp), expected);
    }

    #[test]
    fn comparisons_match_reference((a, b) in pair()) {
        let (w, s, x, y) = common(a, b);
        let ord = if s { sext(x, w).cmp(&sext(y, w)) } else { x.cmp(&y) };
        let (la, lb) = (lv(a), lv(b));
        prop_assert_eq!(la.lt(&lb), bit(ord.is_lt()));
        prop_assert_eq!(la.le(&lb), bit(ord.is_le()));
        prop_assert_eq!(la.gt(&lb), bit(ord.is_gt()));
        prop_assert_eq!(la.ge(&lb), bit(ord.is_ge()));
        prop_assert_eq!(la.logic_eq(&lb), bit(x == y));
        prop_assert_eq!(la.logic_ne(&lb), bit(x != y));
        prop_assert_eq!(la.case_eq(&lb), bit(x == y));
        prop_assert_eq!(la.case_ne(&lb), bit(x != y));
        prop_assert_eq!(la.wildcard_eq(&lb), bit(x == y));
        prop_assert_eq!(la.wildcard_ne(&lb), bit(x != y));
    }

    #[test]
    fn bitwise_match_reference((a, b) in pair()) {
        let (w, s, x, y) = common(a, b);
        let (la, lb) = (lv(a), lv(b));
        prop_assert_eq!(la.and(&lb), mk(w, x & y, s));
        prop_assert_eq!(la.or(&lb), mk(w, x | y, s));
        prop_assert_eq!(la.xor(&lb), mk(w, x ^ y, s));
        prop_assert_eq!(la.xnor(&lb), mk(w, !(x ^ y), s));
        prop_assert_eq!(la.not(), mk(a.w, !a.v, a.s));
    }

    #[test]
    fn logical_match_reference((a, b) in pair()) {
        let (la, lb) = (lv(a), lv(b));
        let (ta, tb) = (a.v != 0, b.v != 0);
        prop_assert_eq!(la.logical_and(&lb), bit(ta && tb));
        prop_assert_eq!(la.logical_or(&lb), bit(ta || tb));
        prop_assert_eq!(la.logical_not(), bit(!ta));
        prop_assert_eq!(la.to_bool(), Some(ta));
    }

    #[test]
    fn reductions_match_reference(a in operand()) {
        let la = lv(a);
        let all = a.v == mask(a.w);
        let any = a.v != 0;
        let odd = a.v.count_ones() % 2 == 1;
        prop_assert_eq!(la.reduce_and(), bit(all));
        prop_assert_eq!(la.reduce_or(), bit(any));
        prop_assert_eq!(la.reduce_xor(), bit(odd));
        prop_assert_eq!(la.reduce_nand(), bit(!all));
        prop_assert_eq!(la.reduce_nor(), bit(!any));
        prop_assert_eq!(la.reduce_xnor(), bit(!odd));
    }

    #[test]
    fn shifts_match_reference(a in operand(), amount in 0u32..=140, aw in 8u32..=16, asigned in any::<bool>()) {
        let la = lv(a);
        let amt = mk(aw, u128::from(amount), asigned);
        let w = a.w;
        let shl = if amount >= w { 0 } else { a.v << amount };
        let shr = if amount >= w { 0 } else { a.v >> amount };
        let ashr = if a.s { (sext(a.v, w) >> amount.min(127)) as u128 } else { shr };
        prop_assert_eq!(la.shl(&amt), mk(w, shl, a.s));
        prop_assert_eq!(la.ashl(&amt), mk(w, shl, a.s));
        prop_assert_eq!(la.shr(&amt), mk(w, shr, a.s));
        prop_assert_eq!(la.ashr(&amt), mk(w, ashr, a.s));
    }

    #[test]
    fn resize_matches_reference(a in operand(), w in 1u32..=128) {
        prop_assert_eq!(lv(a).resize(w), mk(w, ext(a, w), a.s));
    }

    #[test]
    fn conversions_match_reference(a in operand()) {
        let la = lv(a);
        let negative = a.s && sext(a.v, a.w) < 0;
        let expected_u64 = if negative { None } else { u64::try_from(a.v).ok() };
        let expected_i64 = if a.s { i64::try_from(sext(a.v, a.w)).ok() } else { i64::try_from(a.v).ok() };
        prop_assert_eq!(la.to_u64(), expected_u64);
        prop_assert_eq!(la.to_i64(), expected_i64);
        prop_assert_eq!(la.to_binary_string(), format!("{:0w$b}", a.v, w = a.w as usize));
        prop_assert_eq!(la.to_hex_string(), format!("{:0w$x}", a.v, w = a.w.div_ceil(4) as usize));
        let decimal = if a.s { sext(a.v, a.w).to_string() } else { a.v.to_string() };
        prop_assert_eq!(la.to_decimal_string(), decimal);
    }

    #[test]
    fn unknown_operands_make_arithmetic_x((x, y) in bits_pair()) {
        let a = LogicVec::from_bits(&x);
        let b = LogicVec::from_bits(&y);
        let w = a.width();
        let all_x = LogicVec::xs(w);
        if !a.is_known() || !b.is_known() {
            prop_assert_eq!(a.add(&b), all_x.clone());
            prop_assert_eq!(a.sub(&b), all_x.clone());
            prop_assert_eq!(a.mul(&b), all_x.clone());
            prop_assert_eq!(a.div(&b), all_x.clone());
            prop_assert_eq!(a.rem(&b), all_x.clone());
            prop_assert_eq!(a.pow(&b), all_x.clone());
            prop_assert_eq!(a.lt(&b).get(0), Bit::X);
            prop_assert_eq!(a.ge(&b).get(0), Bit::X);
        }
        if !b.is_known() {
            prop_assert_eq!(a.shl(&b), all_x.clone());
            prop_assert_eq!(a.ashr(&b), all_x.clone());
        }
        if !a.is_known() {
            prop_assert_eq!(a.neg(), all_x);
        }
    }

    #[test]
    fn bitwise_follow_truth_tables((x, y) in bits_pair()) {
        let a = LogicVec::from_bits(&x);
        let b = LogicVec::from_bits(&y);
        let zip = |f: fn(Bit, Bit) -> Bit| -> Vec<Bit> {
            x.iter().zip(&y).map(|(&p, &q)| f(p, q)).collect()
        };
        prop_assert_eq!(bits_of(&a.and(&b)), zip(and_bit));
        prop_assert_eq!(bits_of(&a.or(&b)), zip(or_bit));
        prop_assert_eq!(bits_of(&a.xor(&b)), zip(xor_bit));
        prop_assert_eq!(bits_of(&a.xnor(&b)), zip(|p, q| !xor_bit(p, q)));
        prop_assert_eq!(bits_of(&a.not()), x.iter().map(|&p| !p).collect::<Vec<_>>());
    }

    #[test]
    fn equality_operators_follow_bits((x, y) in bits_pair()) {
        let a = LogicVec::from_bits(&x);
        let b = LogicVec::from_bits(&y);
        let pairs: Vec<(Bit, Bit)> = x.iter().copied().zip(y.iter().copied()).collect();
        let mismatch = pairs.iter().any(|&(p, q)| p.is_known() && q.is_known() && p != q);
        let unknown = pairs.iter().any(|&(p, q)| !p.is_known() || !q.is_known());
        let eq = if mismatch { Bit::Zero } else if unknown { Bit::X } else { Bit::One };
        prop_assert_eq!(a.logic_eq(&b).get(0), eq);
        prop_assert_eq!(a.logic_ne(&b).get(0), !eq);
        prop_assert_eq!(a.case_eq(&b).get(0), Bit::from(x == y));
        prop_assert_eq!(a.case_ne(&b).get(0), Bit::from(x != y));
        prop_assert_eq!(a.case_eq(&a).get(0), Bit::One);
        let cared: Vec<(Bit, Bit)> = pairs.iter().copied().filter(|&(_, q)| q.is_known()).collect();
        let wild_mismatch = cared.iter().any(|&(p, q)| p.is_known() && p != q);
        let wild_unknown = cared.iter().any(|&(p, _)| !p.is_known());
        let weq = if wild_mismatch { Bit::Zero } else if wild_unknown { Bit::X } else { Bit::One };
        prop_assert_eq!(a.wildcard_eq(&b).get(0), weq);
        prop_assert_eq!(a.wildcard_ne(&b).get(0), !weq);
        prop_assert_eq!(a.wildcard_eq(&LogicVec::xs(a.width())).get(0), Bit::One);
    }

    #[test]
    fn conditional_merges_bits((x, y) in bits_pair(), cond in bits(1..=3)) {
        let a = LogicVec::from_bits(&x);
        let b = LogicVec::from_bits(&y);
        let c = LogicVec::from_bits(&cond);
        let r = LogicVec::conditional(&c, &a, &b);
        match c.to_bool() {
            Some(true) => prop_assert_eq!(r, a),
            Some(false) => prop_assert_eq!(r, b),
            None => {
                let merged: Vec<Bit> = x
                    .iter()
                    .zip(&y)
                    .map(|(&p, &q)| if p == q && p.is_known() { p } else { Bit::X })
                    .collect();
                prop_assert_eq!(bits_of(&r), merged);
            }
        }
    }

    #[test]
    fn shifts_move_bits(x in bits(1..=200), amount in 0u32..=210) {
        let a = LogicVec::from_bits(&x);
        let amt = LogicVec::from_u64(8, u64::from(amount), false);
        let w = a.width();
        let shl = a.shl(&amt);
        let shr = a.shr(&amt);
        let ashr = a.clone().with_signed(true).ashr(&amt);
        let sign = a.get(w - 1);
        for i in 0..w {
            let left = if i >= amount { a.get(i - amount) } else { Bit::Zero };
            let src = u64::from(i) + u64::from(amount);
            let right = u32::try_from(src).ok().filter(|&j| j < w).map_or(Bit::Zero, |j| a.get(j));
            let arith = u32::try_from(src).ok().filter(|&j| j < w).map_or(sign, |j| a.get(j));
            prop_assert_eq!(shl.get(i), left);
            prop_assert_eq!(shr.get(i), right);
            prop_assert_eq!(ashr.get(i), arith);
        }
    }

    #[test]
    fn concat_then_select_recovers_parts(parts in prop::collection::vec(bits(1..=90), 1..=5)) {
        let vecs: Vec<LogicVec> = parts.iter().map(|p| LogicVec::from_bits(p)).collect();
        let joined = LogicVec::concat(&vecs).unwrap();
        let total: usize = parts.iter().map(Vec::len).sum();
        prop_assert_eq!(joined.width() as usize, total);
        let mut lsb = 0i64;
        for part in vecs.iter().rev() {
            prop_assert_eq!(&joined.part_select(Some(lsb), part.width()), part);
            lsb += i64::from(part.width());
        }
    }

    #[test]
    fn signed_resize_extends_sign_bit(x in bits(1..=100), w in 1u32..=200) {
        let a = LogicVec::from_bits(&x).with_signed(true);
        let r = a.resize(w);
        let sign = a.get(a.width() - 1);
        for i in 0..w {
            let expected = if i < a.width() { a.get(i) } else { sign };
            prop_assert_eq!(r.get(i), expected);
        }
    }

    #[test]
    fn display_round_trips(x in bits(1..=200), signed in any::<bool>()) {
        let a = LogicVec::from_bits(&x).with_signed(signed);
        let text = a.to_string();
        let (size, rest) = text.split_once('\'').unwrap();
        let (signed_text, rest) = match rest.strip_prefix('s') {
            Some(r) => (true, r),
            None => (false, rest),
        };
        let base = Base::from_char(rest.chars().next().unwrap()).unwrap();
        let parsed = parse_literal(Some(size.parse().unwrap()), signed_text, base, &rest[1..]).unwrap();
        prop_assert!(!parsed.truncated);
        prop_assert_eq!(parsed.value, a);
    }
}
