// SPDX-License-Identifier: Apache-2.0
//! Integer literal parsing (LRM 5.7.1).

use verilox_const::{parse_decimal, parse_literal, Base, Bit, Literal, LiteralError, LogicVec};

fn lit(size: Option<u32>, signed: bool, base: Base, digits: &str) -> Literal {
    match parse_literal(size, signed, base, digits) {
        Ok(l) => l,
        Err(e) => unreachable!("{digits}: {e}"),
    }
}

fn bin(size: Option<u32>, signed: bool, base: Base, digits: &str) -> String {
    lit(size, signed, base, digits).value.to_binary_string()
}

/// The offset of the digit at fault, and the character if it is not a digit.
fn bad_digit<T>(r: Result<T, LiteralError>) -> Option<(usize, Option<char>)> {
    match r.err()? {
        LiteralError::InvalidDigit { offset, ch, .. } => Some((offset, Some(ch))),
        LiteralError::MixedDecimalUnknown { offset, .. } => Some((offset, None)),
        _ => None,
    }
}

#[test]
fn lrm_unsized_examples() {
    let v = parse_decimal("659").unwrap();
    assert_eq!(v.value.width(), 32);
    assert!(v.value.is_signed());
    assert_eq!(v.value.to_i64(), Some(659));

    let v = lit(None, false, Base::Hex, "837FF").value;
    assert_eq!(v.width(), 32);
    assert!(!v.is_signed());
    assert_eq!(v.to_u64(), Some(0x837ff));

    let v = lit(None, false, Base::Octal, "7460").value;
    assert_eq!(v.width(), 32);
    assert_eq!(v.to_u64(), Some(0o7460));

    let v = parse_decimal("27_195_000").unwrap().value;
    assert_eq!(v.to_i64(), Some(27_195_000));
}

#[test]
fn lrm_sized_examples() {
    assert_eq!(bin(Some(4), false, Base::Binary, "1001"), "1001");
    let v = lit(Some(5), false, Base::Decimal, "3").value;
    assert_eq!(v.width(), 5);
    assert_eq!(v.to_u64(), Some(3));
    assert_eq!(bin(Some(3), false, Base::Binary, "01x"), "01x");
    assert_eq!(bin(Some(12), false, Base::Hex, "x"), "x".repeat(12));
    assert_eq!(bin(Some(16), false, Base::Hex, "z"), "z".repeat(16));
    assert_eq!(
        bin(Some(16), false, Base::Binary, "0011_0101_0001_1111"),
        "0011010100011111"
    );
    assert_eq!(
        lit(Some(32), false, Base::Hex, "12ab_f001").value.to_u64(),
        Some(0x12ab_f001)
    );
}

#[test]
fn lrm_signed_examples() {
    let minus_six = lit(Some(8), false, Base::Decimal, "6").value.neg();
    assert_eq!(minus_six.to_hex_string(), "fa");

    let v = lit(Some(4), true, Base::Hex, "f").value;
    assert!(v.is_signed());
    assert_eq!(v.to_binary_string(), "1111");
    assert_eq!(v.to_i64(), Some(-1));
    let alt = lit(Some(4), false, Base::Hex, "1").value.neg();
    assert_eq!(alt.to_binary_string(), "1111");

    let l = lit(Some(4), true, Base::Decimal, "15");
    assert!(!l.truncated);
    assert_eq!(l.value.neg().to_binary_string(), "0001");

    let q = lit(Some(16), true, Base::Decimal, "?").value;
    let z = lit(Some(16), true, Base::Binary, "z").value;
    assert_eq!(q, z);
    assert_eq!(q.to_binary_string(), "z".repeat(16));
    assert!(q.is_signed());
}

#[test]
fn lrm_padding_examples() {
    let twelve = |digits: &str| {
        lit(None, false, Base::Hex, digits)
            .value
            .resize(12)
            .to_hex_string()
    };
    assert_eq!(twelve("x"), "xxx");
    assert_eq!(twelve("3x"), "03x");
    assert_eq!(twelve("z3"), "zz3");
    assert_eq!(twelve("0z3"), "0z3");

    let e = lit(None, false, Base::Hex, "5").value.resize(85);
    assert_eq!(e.to_binary_string(), format!("{}101", "0".repeat(82)));
    let f = lit(None, false, Base::Hex, "x").value;
    assert_eq!(f.width(), 32);
    assert_eq!(f, LogicVec::xs(32));
    let g = lit(None, false, Base::Hex, "z").value;
    assert_eq!(g, LogicVec::zs(32));
}

#[test]
fn padding_follows_leftmost_digit() {
    assert_eq!(bin(Some(8), false, Base::Binary, "1x"), "0000001x");
    assert_eq!(bin(Some(8), false, Base::Binary, "x1"), "xxxxxxx1");
    assert_eq!(bin(Some(8), false, Base::Binary, "z0"), "zzzzzzz0");
    assert_eq!(bin(Some(8), false, Base::Binary, "?"), "zzzzzzzz");
    assert_eq!(bin(Some(8), false, Base::Hex, "0x"), "0000xxxx");
    assert_eq!(bin(Some(10), false, Base::Octal, "x7"), "xxxxxxx111");
    assert_eq!(bin(Some(10), false, Base::Octal, "z1"), "zzzzzzz001");
    assert_eq!(bin(Some(6), false, Base::Decimal, "x"), "xxxxxx");
    assert_eq!(bin(Some(6), false, Base::Decimal, "Z_"), "zzzzzz");
    assert_eq!(bin(Some(8), true, Base::Hex, "f"), "00001111");
}

#[test]
fn unsized_width() {
    let v = lit(None, false, Base::Hex, "1_0000_0000").value;
    assert_eq!(v.width(), 33);
    let v = lit(None, false, Base::Hex, "0000_0000_0000_0001").value;
    assert_eq!(v.width(), 32);
    let v = lit(None, false, Base::Hex, "x_0000_0000").value;
    assert_eq!(v.width(), 36);
    assert_eq!(v.to_hex_string(), "x00000000");
    let v = lit(None, false, Base::Hex, "0x").value;
    assert_eq!(v.width(), 32);
    assert_eq!(v.to_hex_string(), "0000000x");
    let v = lit(None, false, Base::Decimal, "x").value;
    assert_eq!(v, LogicVec::xs(32));
    let v = lit(None, true, Base::Decimal, "18446744073709551616").value;
    assert_eq!(v.width(), 65);
    assert!(v.is_signed());
    let v = lit(None, true, Base::Hex, "ffff_ffff").value;
    assert_eq!(v.width(), 32);
    assert_eq!(v.to_i64(), Some(-1));
}

#[test]
fn simple_decimal_stays_non_negative() {
    let v = parse_decimal("4294967295").unwrap().value;
    assert_eq!(v.width(), 33);
    assert_eq!(v.to_i64(), Some(4_294_967_295));
    let v = parse_decimal("2147483647").unwrap().value;
    assert_eq!(v.width(), 32);
    let v = parse_decimal("2147483648").unwrap().value;
    assert_eq!(v.width(), 33);
    assert_eq!(v.to_i64(), Some(2_147_483_648));
    let v = parse_decimal("0").unwrap().value;
    assert_eq!(v, LogicVec::zeros(32).with_signed(true));
    for (digits, width) in [
        ("999_999_999_999_999_999", 61),
        ("1000000000000000000", 61),
        ("9223372036854775807", 64),
        ("9223372036854775808", 65),
    ] {
        let v = parse_decimal(digits).unwrap().value;
        assert_eq!(v.width(), width, "{digits}");
        assert_eq!(v.to_decimal_string(), digits.replace('_', ""));
    }
    assert_eq!(parse_decimal("_"), Err(LiteralError::NoDigits));
    assert_eq!(bad_digit(parse_decimal("1x")), Some((1, Some('x'))));
    assert_eq!(bad_digit(parse_decimal("x")), Some((0, Some('x'))));
}

#[test]
fn truncation() {
    let l = lit(Some(4), false, Base::Hex, "ff");
    assert!(l.truncated);
    assert_eq!(l.value.to_hex_string(), "f");
    let l = lit(Some(4), false, Base::Hex, "0f");
    assert!(!l.truncated);
    let l = lit(Some(3), false, Base::Hex, "7");
    assert!(!l.truncated);
    let l = lit(Some(3), false, Base::Hex, "8");
    assert!(l.truncated);
    assert_eq!(l.value.to_u64(), Some(0));
    let l = lit(Some(4), false, Base::Decimal, "20");
    assert!(l.truncated);
    assert_eq!(l.value.to_u64(), Some(4));
    let l = lit(Some(4), false, Base::Decimal, "15");
    assert!(!l.truncated);
    let l = lit(Some(2), false, Base::Hex, "x");
    assert!(!l.truncated);
    assert_eq!(l.value.to_binary_string(), "xx");
    let l = lit(Some(6), false, Base::Hex, "x0");
    assert!(!l.truncated);
    assert_eq!(l.value.to_binary_string(), "xx0000");
    let l = lit(Some(4), false, Base::Hex, "xf");
    assert!(l.truncated);
    assert_eq!(l.value.to_binary_string(), "1111");
    let l = lit(Some(4), false, Base::Binary, "z1x0z");
    assert!(l.truncated);
    let l = lit(Some(2), false, Base::Binary, "0xx");
    assert!(!l.truncated);
    let l = lit(Some(2), false, Base::Hex, "zx");
    assert!(l.truncated);
    assert_eq!(l.value.to_binary_string(), "xx");
}

#[test]
fn signed_literals() {
    let v = lit(Some(8), true, Base::Decimal, "200").value;
    assert_eq!(v.to_i64(), Some(-56));
    assert_eq!(v.to_u64(), None);
    let v = lit(Some(8), true, Base::Octal, "377").value;
    assert_eq!(v.to_i64(), Some(-1));
    let v = lit(Some(8), true, Base::Binary, "0111_1111").value;
    assert_eq!(v.to_i64(), Some(127));
    let v = lit(Some(1), true, Base::Binary, "1").value;
    assert_eq!(v.to_i64(), Some(-1));
}

#[test]
fn wide_literals() {
    let l = lit(Some(200), false, Base::Hex, &"f".repeat(50));
    assert!(!l.truncated);
    assert_eq!(l.value, LogicVec::ones(200));
    let decimal = "1606938044258990275541962092341162602522202993782792835301375";
    let l = lit(Some(200), false, Base::Decimal, decimal);
    assert!(!l.truncated);
    assert_eq!(l.value, LogicVec::ones(200));
    assert_eq!(l.value.to_decimal_string(), decimal);
    let l = lit(Some(199), false, Base::Decimal, decimal);
    assert!(l.truncated);
    assert_eq!(l.value, LogicVec::ones(199));
    let l = lit(Some(70), false, Base::Octal, "1_2345_6701_2345_6701_2345");
    assert_eq!(
        l.value.to_biguint().unwrap().to_str_radix(8),
        "123456701234567012345"
    );
}

#[test]
fn errors() {
    assert_eq!(
        parse_literal(Some(0), false, Base::Hex, "f"),
        Err(LiteralError::ZeroSize)
    );
    assert_eq!(
        parse_literal(None, false, Base::Hex, ""),
        Err(LiteralError::NoDigits)
    );
    assert_eq!(
        parse_literal(None, false, Base::Hex, "__"),
        Err(LiteralError::NoDigits)
    );
    assert_eq!(
        bad_digit(parse_literal(Some(4), false, Base::Binary, "1021")),
        Some((2, Some('2')))
    );
    assert_eq!(
        bad_digit(parse_literal(Some(4), false, Base::Octal, "8")),
        Some((0, Some('8')))
    );
    assert_eq!(
        bad_digit(parse_literal(Some(4), false, Base::Hex, "fg")),
        Some((1, Some('g')))
    );
    assert_eq!(
        bad_digit(parse_literal(Some(8), false, Base::Decimal, "-6")),
        Some((0, Some('-')))
    );
    assert_eq!(
        bad_digit(parse_literal(Some(8), false, Base::Decimal, "1x")),
        Some((1, None))
    );
    assert_eq!(
        bad_digit(parse_literal(Some(8), false, Base::Decimal, "xx")),
        Some((0, None))
    );
    assert_eq!(
        bad_digit(parse_literal(Some(8), false, Base::Hex, "f f")),
        Some((1, Some(' ')))
    );
    assert_eq!(
        bad_digit(parse_literal(Some(8), false, Base::Hex, "\u{e9}")),
        Some((0, Some('\u{e9}')))
    );
    assert!(!LiteralError::TooWide.to_string().is_empty());
}

#[test]
fn base_letters() {
    assert_eq!(Base::from_char('b'), Some(Base::Binary));
    assert_eq!(Base::from_char('O'), Some(Base::Octal));
    assert_eq!(Base::from_char('D'), Some(Base::Decimal));
    assert_eq!(Base::from_char('h'), Some(Base::Hex));
    assert_eq!(Base::from_char('s'), None);
}

#[test]
fn uppercase_unknown_digits() {
    let v = lit(Some(8), false, Base::Hex, "XZ").value;
    assert_eq!(v.to_binary_string(), "xxxxzzzz");
    assert_eq!(v.get(0), Bit::Z);
    assert_eq!(v.get(7), Bit::X);
}

#[test]
fn decimal_across_chunk_boundaries() {
    use num_bigint::BigUint;
    for digits in [
        "1234567890123456789",
        "12345678901234567890",
        "99999999999999999999999999999999999999",
        "340282366920938463463374607431768211455",
        "1_000_000_000_000_000_000_000_000_000_000_001",
    ] {
        let plain: String = digits.chars().filter(|c| *c != '_').collect();
        let want = BigUint::parse_bytes(plain.as_bytes(), 10).unwrap();
        let got = lit(None, false, Base::Decimal, digits).value;
        assert_eq!(got.to_biguint(), Some(want), "{digits}");
    }
}

#[test]
fn long_sized_decimal_keeps_low_bits_and_reports_truncation() {
    let digits = format!("{}7", "9".repeat(400_000));
    let l = lit(Some(8), false, Base::Decimal, &digits);
    assert!(l.truncated);
    // 10^400001 - 3 = 7 (mod 256): 10^n is 0 mod 256 for n >= 8.
    assert_eq!(l.value.to_u64(), Some(253));
    let small = lit(Some(64), false, Base::Decimal, "18446744073709551615");
    assert!(!small.truncated);
    assert!(lit(Some(64), false, Base::Decimal, "18446744073709551616").truncated);
}
