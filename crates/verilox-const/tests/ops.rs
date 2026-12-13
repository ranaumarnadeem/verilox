// SPDX-License-Identifier: Apache-2.0
//! Operator results on hand-picked 4-state values (LRM 11.4).

use num_bigint::{BigInt, BigUint};
use verilox_const::{Bit, LogicVec};

/// Builds an unsigned vector from a binary string, most significant bit first.
fn v(s: &str) -> LogicVec {
    let bits: Vec<Bit> = s.chars().rev().filter_map(Bit::from_char).collect();
    LogicVec::from_bits(&bits)
}

fn sv(s: &str) -> LogicVec {
    v(s).with_signed(true)
}

fn n(width: u32, value: u64) -> LogicVec {
    LogicVec::from_u64(width, value, false)
}

fn i(width: u32, value: i64) -> LogicVec {
    LogicVec::from_i64(width, value, true)
}

fn b(x: &LogicVec) -> String {
    x.to_binary_string()
}

const ROWS: &str = "0000_1111_xxxx_zzzz";
const COLS: &str = "01xz_01xz_01xz_01xz";

#[test]
fn and_truth_table() {
    assert_eq!(b(&v(ROWS).and(&v(COLS))), "000001xx0xxx0xxx");
}

#[test]
fn or_truth_table() {
    assert_eq!(b(&v(ROWS).or(&v(COLS))), "01xx1111x1xxx1xx");
}

#[test]
fn xor_truth_table() {
    assert_eq!(b(&v(ROWS).xor(&v(COLS))), "01xx10xxxxxxxxxx");
}

#[test]
fn xnor_truth_table() {
    assert_eq!(b(&v(ROWS).xnor(&v(COLS))), "10xx01xxxxxxxxxx");
}

#[test]
fn not_truth_table() {
    assert_eq!(b(&v("01xz").not()), "10xx");
    assert!(sv("01").not().is_signed());
}

#[test]
fn bitwise_width_and_sign() {
    let r = sv("10").and(&sv("0111"));
    assert_eq!(r.width(), 4);
    assert!(r.is_signed());
    assert_eq!(b(&r), "0110");
    let r = sv("10").or(&v("0001"));
    assert!(!r.is_signed());
    assert_eq!(b(&r), "1111");
    let r = v("10").or(&v("0001"));
    assert_eq!(b(&r), "0011");
    assert_eq!(b(&sv("x0").or(&v("0000"))), "xxx0");
}

#[test]
fn reductions() {
    let red = |s: &str| {
        let x = v(s);
        [
            x.reduce_and(),
            x.reduce_or(),
            x.reduce_xor(),
            x.reduce_nand(),
            x.reduce_nor(),
            x.reduce_xnor(),
        ]
        .iter()
        .map(|r| {
            assert_eq!(r.width(), 1);
            r.get(0).to_char()
        })
        .collect::<String>()
    };
    assert_eq!(red("0000"), "000111");
    assert_eq!(red("1111"), "110001");
    assert_eq!(red("0110"), "010101");
    assert_eq!(red("0111"), "011100");
    assert_eq!(red("11x1"), "x1xx0x");
    assert_eq!(red("0x00"), "0xx1xx");
    assert_eq!(red("0z1x"), "01x10x");
    assert_eq!(red("z"), "xxxxxx");
    let wide = LogicVec::ones(130);
    assert_eq!(wide.reduce_and().get(0), Bit::One);
    assert_eq!(wide.reduce_xor().get(0), Bit::Zero);
    let mut wide = LogicVec::zeros(130);
    wide.set(129, Bit::One);
    assert_eq!(wide.reduce_or().get(0), Bit::One);
    assert_eq!(wide.reduce_and().get(0), Bit::Zero);
}

#[test]
fn logical_operators() {
    let t = |x: LogicVec| x.get(0).to_char();
    assert_eq!(t(v("0x").logical_and(&v("10"))), 'x');
    assert_eq!(t(v("00").logical_and(&v("x"))), '0');
    assert_eq!(t(v("x").logical_and(&v("00"))), '0');
    assert_eq!(t(v("1x").logical_and(&v("10"))), '1');
    assert_eq!(t(v("x").logical_or(&v("1"))), '1');
    assert_eq!(t(v("00").logical_or(&v("0"))), '0');
    assert_eq!(t(v("z").logical_or(&v("0"))), 'x');
    assert_eq!(t(v("0x").logical_not()), 'x');
    assert_eq!(t(v("00").logical_not()), '1');
    assert_eq!(t(v("1x").logical_not()), '0');
    assert_eq!(v("1x").to_bool(), Some(true));
    assert_eq!(v("0x").to_bool(), None);
    assert_eq!(v("00").to_bool(), Some(false));
}

#[test]
fn equality_operators() {
    let t = |x: LogicVec| x.get(0).to_char();
    assert_eq!(t(v("1x").logic_eq(&v("0x"))), '0');
    assert_eq!(t(v("1x").logic_eq(&v("1x"))), 'x');
    assert_eq!(t(v("1z").logic_eq(&v("1x"))), 'x');
    assert_eq!(t(v("10").logic_eq(&v("10"))), '1');
    assert_eq!(t(v("1x").logic_ne(&v("0x"))), '1');
    assert_eq!(t(v("1x").logic_ne(&v("1x"))), 'x');
    assert_eq!(t(v("10").logic_ne(&v("10"))), '0');

    assert_eq!(t(v("1x").case_eq(&v("1x"))), '1');
    assert_eq!(t(v("1x").case_eq(&v("1z"))), '0');
    assert_eq!(t(v("10").case_eq(&v("10"))), '1');
    assert_eq!(t(v("1z").case_ne(&v("1x"))), '1');
    assert_eq!(t(v("1z").case_ne(&v("1z"))), '0');

    assert_eq!(t(v("1010").wildcard_eq(&v("1x1z"))), '1');
    assert_eq!(t(v("1x10").wildcard_eq(&v("1x1z"))), '1');
    assert_eq!(t(v("x010").wildcard_eq(&v("1x1z"))), 'x');
    assert_eq!(t(v("x000").wildcard_eq(&v("1x1z"))), '0');
    assert_eq!(t(v("1010").wildcard_eq(&v("1010"))), '1');
    assert_eq!(t(v("1x1z").wildcard_eq(&v("1010"))), 'x');
    assert_eq!(t(v("x000").wildcard_ne(&v("1x1z"))), '1');
    assert_eq!(t(v("x010").wildcard_ne(&v("1x1z"))), 'x');
    assert_eq!(t(v("1010").wildcard_ne(&v("1x1z"))), '0');
}

#[test]
fn equality_extends_operands() {
    let t = |x: LogicVec| x.get(0).to_char();
    assert_eq!(t(v("1").logic_eq(&v("001"))), '1');
    assert_eq!(t(sv("1").logic_eq(&sv("111"))), '1');
    assert_eq!(t(sv("1").logic_eq(&v("111"))), '1');
    assert_eq!(t(v("1").logic_eq(&v("111"))), '0');
    assert_eq!(t(sv("x").case_eq(&v("xxx"))), '1');
    assert_eq!(t(v("x").case_eq(&v("00x"))), '1');
    assert_eq!(t(v("x").wildcard_eq(&v("0x"))), '1');
}

#[test]
fn relational_operators() {
    let t = |x: LogicVec| x.get(0).to_char();
    assert_eq!(t(v("0011").lt(&v("0100"))), '1');
    assert_eq!(t(sv("1111").lt(&sv("0001"))), '1');
    assert_eq!(t(sv("1111").lt(&v("0001"))), '0');
    assert_eq!(t(v("1x").lt(&v("11"))), 'x');
    assert_eq!(t(v("11").ge(&v("z1"))), 'x');
    assert_eq!(t(sv("11").lt(&sv("0001"))), '1');
    assert_eq!(t(sv("10").le(&sv("1110"))), '1');
    assert_eq!(t(sv("10").gt(&sv("1110"))), '0');
    assert_eq!(t(sv("10").ge(&sv("1110"))), '1');
    assert_eq!(t(sv("1000").gt(&sv("0111"))), '0');
    assert_eq!(t(v("1000").gt(&v("0111"))), '1');
    assert_eq!(t(n(200, 5).lt(&LogicVec::ones(200))), '1');
    assert_eq!(t(LogicVec::ones(200).with_signed(true).lt(&i(200, 0))), '1');
}

#[test]
fn shifts() {
    assert_eq!(b(&v("0011").shl(&n(3, 1))), "0110");
    assert_eq!(b(&v("0011").shl(&n(8, 4))), "0000");
    assert_eq!(b(&v("0011").shl(&n(64, u64::MAX))), "0000");
    assert_eq!(b(&v("1x0z").shl(&n(2, 1))), "x0z0");
    assert_eq!(b(&v("1x0z").shl(&v("0x"))), "xxxx");
    assert_eq!(b(&v("1x0z").shr(&v("z"))), "xxxx");
    assert_eq!(b(&v("1x00").shr(&n(2, 1))), "01x0");
    assert_eq!(b(&sv("1x00").shr(&n(2, 1))), "01x0");
    assert_eq!(b(&v("0001").shl(&sv("11"))), "1000");
    assert_eq!(b(&v("0001").ashl(&n(2, 2))), "0100");
    let mut big_amount = LogicVec::zeros(100);
    big_amount.set(99, Bit::One);
    assert_eq!(b(&v("0011").shl(&big_amount)), "0000");
    assert!(sv("01").shl(&n(1, 1)).is_signed());
}

#[test]
fn arithmetic_shift_right() {
    assert_eq!(b(&sv("1x00").ashr(&n(2, 1))), "11x0");
    assert_eq!(b(&sv("x100").ashr(&n(2, 2))), "xxx1");
    assert_eq!(b(&sv("z100").ashr(&n(2, 3))), "zzzz");
    assert_eq!(b(&v("1000").ashr(&n(2, 1))), "0100");
    assert_eq!(b(&sv("1000").ashr(&n(8, 10))), "1111");
    assert_eq!(b(&sv("0111").ashr(&n(8, 10))), "0000");
    assert_eq!(b(&sv("z000").ashr(&n(8, 10))), "zzzz");
    assert_eq!(b(&sv("1000").ashr(&v("x"))), "xxxx");
    let wide = i(130, -4).ashr(&n(8, 65));
    assert_eq!(wide, i(130, -1));
    let wide = i(130, -1).shr(&n(8, 65));
    assert_eq!(b(&wide), format!("{}{}", "0".repeat(65), "1".repeat(65)));
}

#[test]
fn wide_shift_left() {
    let r = LogicVec::ones(130).shl(&n(8, 65));
    assert_eq!(b(&r), format!("{}{}", "1".repeat(65), "0".repeat(65)));
    let r = n(130, 1).shl(&n(8, 129));
    assert_eq!(r.get(129), Bit::One);
    assert_eq!(r.resize(129).to_u64(), Some(0));
}

#[test]
fn conditional_operator() {
    let a = v("10x1z0");
    let c = v("1001z1");
    assert_eq!(LogicVec::conditional(&v("1"), &a, &c), a);
    assert_eq!(LogicVec::conditional(&v("0"), &a, &c), c);
    assert_eq!(LogicVec::conditional(&v("x1"), &a, &c), a);
    assert_eq!(b(&LogicVec::conditional(&v("x"), &a, &c)), "10x1xx");
    assert_eq!(b(&LogicVec::conditional(&v("z0"), &a, &c)), "10x1xx");
    assert_eq!(b(&LogicVec::conditional(&v("x"), &a, &a)), "10x1x0");
    let r = LogicVec::conditional(&v("1"), &sv("10"), &sv("0001"));
    assert_eq!(b(&r), "1110");
    assert!(r.is_signed());
    let r = LogicVec::conditional(&v("1"), &sv("10"), &v("0001"));
    assert_eq!(b(&r), "1110");
    assert!(!r.is_signed());
    let r = LogicVec::conditional(&v("x"), &v("10"), &v("0010"));
    assert_eq!(b(&r), "0010");
}

#[test]
fn concat_and_replicate() {
    let r = LogicVec::concat(&[v("10"), sv("x"), v("0z1")]).unwrap();
    assert_eq!(b(&r), "10x0z1");
    assert!(!r.is_signed());
    assert_eq!(LogicVec::concat(&[]), None);
    let parts: Vec<LogicVec> = (0..5).map(|k| n(37, 1 << k)).collect();
    let r = LogicVec::concat(&parts).unwrap();
    assert_eq!(r.width(), 185);
    for (k, part) in parts.iter().rev().enumerate() {
        let lsb = i64::try_from(k).unwrap() * 37;
        assert_eq!(&r.part_select(Some(lsb), 37), part);
    }
    assert_eq!(b(&v("1x").replicate(3).unwrap()), "1x1x1x");
    assert!(!sv("1").replicate(2).unwrap().is_signed());
    assert_eq!(v("1").replicate(0), None);
    assert_eq!(LogicVec::zeros(2).replicate(u32::MAX), None);
    assert_eq!(
        LogicVec::ones(100).replicate(3).unwrap(),
        LogicVec::ones(300)
    );
}

#[test]
fn selects() {
    let x = sv("1x0z10");
    assert_eq!(b(&x.part_select(Some(1), 3)), "0z1");
    assert_eq!(b(&x.part_select(Some(4), 4)), "xx1x");
    assert_eq!(b(&x.part_select(Some(-2), 3)), "0xx");
    assert_eq!(b(&x.part_select(Some(-5), 3)), "xxx");
    assert_eq!(b(&x.part_select(None, 3)), "xxx");
    assert_eq!(b(&x.part_select(Some(i64::MAX), 4)), "xxxx");
    assert_eq!(b(&x.part_select(Some(i64::MIN), 4)), "xxxx");
    assert_eq!(b(&x.part_select(Some(0), 6)), "1x0z10");
    assert!(!x.part_select(Some(0), 6).is_signed());
    assert_eq!(b(&x.bit_select(Some(5))), "1");
    assert_eq!(b(&x.bit_select(Some(4))), "x");
    assert_eq!(b(&x.bit_select(Some(6))), "x");
    assert_eq!(b(&x.bit_select(Some(-1))), "x");
    assert_eq!(b(&x.bit_select(None)), "x");
    let wide = LogicVec::from_biguint(200, &(BigUint::from(0xabcu32) << 100u32), false);
    assert_eq!(wide.part_select(Some(100), 12).to_u64(), Some(0xabc));
    assert_eq!(wide.part_select(Some(98), 16).to_u64(), Some(0xabc << 2));
}

#[test]
fn arithmetic_examples() {
    assert_eq!(n(8, 200).add(&n(8, 100)), n(8, 44));
    assert_eq!(n(8, 3).sub(&n(8, 5)), n(8, 254));
    assert_eq!(n(8, 20).mul(&n(8, 13)), n(8, 4));
    assert_eq!(v("1x").add(&v("01")), LogicVec::xs(2));
    assert_eq!(sv("1x").add(&sv("01")), LogicVec::xs(2).with_signed(true));
    assert_eq!(n(8, 7).div(&n(8, 0)), LogicVec::xs(8));
    assert_eq!(n(8, 7).rem(&n(8, 0)), LogicVec::xs(8));
    assert_eq!(i(8, -7).div(&i(8, 2)), i(8, -3));
    assert_eq!(i(8, -7).rem(&i(8, 2)), i(8, -1));
    assert_eq!(i(8, 7).rem(&i(8, -2)), i(8, 1));
    assert_eq!(i(8, 7).div(&i(8, -2)), i(8, -3));
    assert_eq!(i(8, -128).div(&i(8, -1)), i(8, -128));
    assert_eq!(i(8, -128).rem(&i(8, -1)), i(8, 0));
    assert_eq!(sv("1111").div(&v("0010")), n(4, 7));
    assert_eq!(i(4, -1).add(&i(8, 1)), i(8, 0));
    assert_eq!(i(4, -1).add(&n(8, 1)), n(8, 0));
    assert_eq!(i(8, 5).neg(), i(8, -5));
    assert_eq!(v("x1").neg(), LogicVec::xs(2));
    assert_eq!(n(8, 0).neg(), n(8, 0));
    let big = LogicVec::ones(200).div(&n(200, 3));
    let expected = ((BigUint::from(1u32) << 200u32) - 1u32) / 3u32;
    assert_eq!(big.to_biguint(), Some(expected));
    let big = i(200, -1000).rem(&i(200, 7));
    assert_eq!(big.to_bigint(), Some(BigInt::from(-1000 % 7)));
    let big = i(200, -1000).div(&i(200, 7));
    assert_eq!(big.to_bigint(), Some(BigInt::from(-1000 / 7)));
}

#[test]
fn power_table() {
    let p = |base: LogicVec, exp: LogicVec| base.pow(&exp);
    assert_eq!(p(i(8, 2), i(8, 3)), i(8, 8));
    assert_eq!(p(i(8, -2), i(8, 3)), i(8, -8));
    assert_eq!(p(i(8, -2), i(8, 2)), i(8, 4));
    assert_eq!(p(i(8, 0), i(8, 0)), i(8, 1));
    assert_eq!(p(i(8, 0), i(8, 5)), i(8, 0));
    assert_eq!(p(i(8, 0), i(8, -1)), LogicVec::xs(8).with_signed(true));
    assert_eq!(p(i(8, 1), i(8, -3)), i(8, 1));
    assert_eq!(p(i(8, -1), i(8, -3)), i(8, -1));
    assert_eq!(p(i(8, -1), i(8, -2)), i(8, 1));
    assert_eq!(p(i(8, 2), i(8, -1)), i(8, 0));
    assert_eq!(p(i(8, -3), i(8, -1)), i(8, 0));
    assert_eq!(p(i(8, 5), i(8, 0)), i(8, 1));
    assert_eq!(p(i(8, -5), i(8, 0)), i(8, 1));
    assert_eq!(p(n(8, 2), n(8, 8)), n(8, 0));
    assert_eq!(p(n(8, 3), n(8, 5)), n(8, 243));
    assert_eq!(p(n(8, 255), i(8, -1)), n(8, 0));
    assert_eq!(p(n(4, 3), n(64, 2)), n(4, 9));
    assert_eq!(p(n(8, 2), n(64, 1 << 40)), n(8, 0));
    assert_eq!(p(n(8, 3), v("x1")), LogicVec::xs(8));
    assert_eq!(p(v("x1"), n(8, 0)), LogicVec::xs(2));
    let big = p(n(128, 2), n(8, 100));
    assert_eq!(big.to_biguint(), Some(BigUint::from(1u128 << 100)));
    let r = p(n(8, 3), n(64, u64::MAX));
    let mut expected = 1u64;
    let mut base = 3u64;
    let mut e = u64::MAX;
    while e > 0 {
        if e & 1 == 1 {
            expected = expected * base % 256;
        }
        base = base * base % 256;
        e >>= 1;
    }
    assert_eq!(r, n(8, expected));
    assert!(p(i(8, 2), n(8, 3)).is_signed());
    assert!(!p(n(8, 2), i(8, 3)).is_signed());
}

#[test]
fn conversions() {
    assert_eq!(n(64, u64::MAX).to_u64(), Some(u64::MAX));
    assert_eq!(n(64, u64::MAX).to_i64(), None);
    assert_eq!(i(128, -1).to_i64(), Some(-1));
    assert_eq!(i(128, -1).to_u64(), None);
    assert_eq!(i(128, -1).to_biguint(), None);
    assert_eq!(i(128, -1).to_bigint(), Some(BigInt::from(-1)));
    assert_eq!(i(64, i64::MIN).to_i64(), Some(i64::MIN));
    assert_eq!(i(65, i64::MIN).to_i64(), Some(i64::MIN));
    assert_eq!(i(65, i64::MIN).with_signed(false).to_i64(), None);
    assert_eq!(n(65, 1).shl(&n(8, 64)).to_u64(), None);
    assert_eq!(i(8, -1).to_u64(), None);
    assert_eq!(i(8, -1).with_signed(false).to_u64(), Some(255));
    assert_eq!(v("1x").to_u64(), None);
    assert_eq!(v("1x").to_i64(), None);
    assert_eq!(v("1x").to_biguint(), None);
    assert_eq!(v("1x").to_bigint(), None);
    let big = BigUint::from(3u32) << 150u32;
    assert_eq!(
        LogicVec::from_biguint(160, &big, false).to_biguint(),
        Some(big.clone())
    );
    assert_eq!(
        LogicVec::from_biguint(151, &big, false).to_biguint(),
        Some(BigUint::from(1u32) << 150u32)
    );
    assert_eq!(
        LogicVec::from_biguint(151, &big, true).to_bigint(),
        Some(-(BigInt::from(1) << 150u32))
    );
}

#[test]
fn constructors_and_bits() {
    assert_eq!(LogicVec::zeros(0).width(), 1);
    assert_eq!(LogicVec::fill(3, Bit::Z), LogicVec::zs(3));
    assert_eq!(LogicVec::fill(3, Bit::One), LogicVec::ones(3));
    assert_eq!(LogicVec::from_bits(&[]), LogicVec::zeros(1));
    assert_eq!(b(&n(4, 0xff)), "1111");
    assert_eq!(
        b(&LogicVec::from_i64(70, -2, false)),
        format!("{}0", "1".repeat(69))
    );
    assert!(!LogicVec::from_i64(70, -2, false).is_signed());
    assert_eq!(
        b(&LogicVec::from_bits(&[Bit::One, Bit::X, Bit::Z, Bit::Zero])),
        "0zx1"
    );
    let mut x = LogicVec::zeros(70);
    x.set(69, Bit::X);
    x.set(64, Bit::One);
    x.set(70, Bit::One);
    assert_eq!(x.get(69), Bit::X);
    assert_eq!(x.get(64), Bit::One);
    assert_eq!(x.get(70), Bit::X);
    assert_eq!(x.get(u32::MAX), Bit::X);
    assert!(!x.is_known());
    x.set(69, Bit::Zero);
    assert!(x.is_known());
    assert_eq!(x.to_u64(), None);
    assert_eq!(x.to_biguint(), Some(BigUint::from(1u32) << 64u32));
}

#[test]
fn resize_and_sign() {
    assert_eq!(b(&sv("10").resize(4)), "1110");
    assert_eq!(b(&v("10").resize(4)), "0010");
    assert_eq!(b(&sv("x0").resize(4)), "xxx0");
    assert_eq!(b(&sv("z0").resize(4)), "zzz0");
    assert_eq!(b(&v("x0").resize(4)), "00x0");
    assert_eq!(b(&sv("1x01").resize(2)), "01");
    assert_eq!(sv("1").resize(0).width(), 1);
    assert_eq!(i(8, -3).resize(200).to_bigint(), Some(BigInt::from(-3)));
    assert_eq!(i(200, -3).resize(8), i(8, -3));
    assert!(!sv("1").with_signed(false).is_signed());
}

#[test]
fn bit_helpers() {
    assert_eq!(!Bit::Zero, Bit::One);
    assert_eq!(!Bit::One, Bit::Zero);
    assert_eq!(!Bit::X, Bit::X);
    assert_eq!(!Bit::Z, Bit::X);
    assert_eq!(Bit::from(true), Bit::One);
    assert!(Bit::Zero.is_known());
    assert!(!Bit::Z.is_known());
    assert_eq!(Bit::from_char('?'), Some(Bit::Z));
    assert_eq!(Bit::from_char('2'), None);
    for bit in [Bit::Zero, Bit::One, Bit::X, Bit::Z] {
        assert_eq!(Bit::from_char(bit.to_char()), Some(bit));
    }
}

#[test]
fn hex_strings() {
    assert_eq!(v("1x0z_xxxx_zzzz_10x1_1z01_xz00").to_hex_string(), "XxzXZX");
    assert_eq!(v("xx_0000").to_hex_string(), "x0");
    assert_eq!(v("1x_0000").to_hex_string(), "X0");
    assert_eq!(v("zz_1010").to_hex_string(), "za");
    assert_eq!(v("0z_1010").to_hex_string(), "Za");
    assert_eq!(n(12, 0xabc).to_hex_string(), "abc");
    assert_eq!(n(1, 1).to_hex_string(), "1");
}

#[test]
fn decimal_strings() {
    assert_eq!(i(8, -5).to_decimal_string(), "-5");
    assert_eq!(n(8, 251).to_decimal_string(), "251");
    assert_eq!(i(8, -128).to_decimal_string(), "-128");
    assert_eq!(LogicVec::xs(8).to_decimal_string(), "x");
    assert_eq!(LogicVec::zs(8).to_decimal_string(), "z");
    assert_eq!(v("1x").to_decimal_string(), "X");
    assert_eq!(v("1z").to_decimal_string(), "Z");
    assert_eq!(v("xz").to_decimal_string(), "X");
    assert_eq!(
        i(128, i64::MIN).mul(&i(128, 4)).to_decimal_string(),
        "-36893488147419103232"
    );
}

#[test]
fn display_and_debug() {
    assert_eq!(n(8, 255).to_string(), "8'hff");
    assert_eq!(n(8, 255).with_signed(true).to_string(), "8'shff");
    assert_eq!(v("1x00").to_string(), "4'b1x00");
    assert_eq!(sv("1x00").to_string(), "4'sb1x00");
    assert_eq!(LogicVec::xs(8).to_string(), "8'hxx");
    assert_eq!(LogicVec::zs(3).to_string(), "3'hz");
    assert_eq!(i(5, -1).to_string(), "5'sh1f");
    assert_eq!(v("xx0000").to_string(), "6'hx0");
    assert_eq!(v("0x0000").to_string(), "6'b0x0000");
    assert_eq!(format!("{:?}", n(8, 255)), "LogicVec(8'hff)");
}
