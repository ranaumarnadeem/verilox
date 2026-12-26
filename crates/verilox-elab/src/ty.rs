// SPDX-License-Identifier: Apache-2.0
use std::sync::Arc;

use verilox_const::LogicVec;
use verilox_span::Span;

/// Built-in base of a type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Base {
    /// `logic`, also implicit net types.
    Logic,
    /// `bit`.
    Bit,
    /// `reg`.
    Reg,
    /// `byte`.
    Byte,
    /// `shortint`.
    Shortint,
    /// `int`.
    Int,
    /// `longint`.
    Longint,
    /// `integer`.
    Integer,
    /// `time`.
    Time,
    /// `real` and `realtime`.
    Real,
    /// `shortreal`.
    Shortreal,
    /// `string`.
    String,
    /// `chandle`, `event`, `void`, and types that are not modeled.
    Other,
    /// Packed struct.
    Struct,
    /// Packed union.
    Union,
    /// Enum with its base.
    Enum,
}

/// A packed struct or union member, with its offset from bit 0.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Member {
    /// Member name.
    pub name: String,
    /// Member type.
    pub ty: Ty,
    /// Offset of the member's least significant bit.
    pub offset: u32,
}

/// A data type with its dimensions resolved to numbers.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Ty {
    /// Base type.
    pub base: Base,
    /// Signedness.
    pub signed: bool,
    /// Width of one element before packed dimensions.
    pub elem_width: u32,
    /// Packed dimensions as `(left, right)`, outermost first.
    pub packed: Vec<(i64, i64)>,
    /// Unpacked dimensions as `(left, right)`, outermost first.
    pub unpacked: Vec<(i64, i64)>,
    /// Struct or union members, first declared first.
    pub members: Arc<[Member]>,
    /// Enum constants and values.
    pub enum_values: Arc<[(String, LogicVec)]>,
    /// Name shown for typedef'd types, such as `pkt_t` or `p::word_t`.
    pub name: Option<String>,
    /// Holds x and z; 2-state types turn them into 0.
    pub four_state: bool,
    /// Has a queue, dynamic or associative dimension, which `unpacked`
    /// leaves out.
    pub(crate) resizable: bool,
    /// Tag bits of a tagged union, above its members (LRM 7.3.2); 0 for
    /// every other type.
    pub tag_width: u32,
    /// The enum type declaration: enums from different declarations are
    /// different types (LRM 6.19.3).
    pub(crate) enum_origin: Option<Span>,
    /// Typedef name of the element that the outermost packed dimensions,
    /// so many of them, are over.
    pub(crate) elem_name: Option<Box<(String, u32)>>,
    /// How many of the last unpacked dimensions are part of `name`.
    pub(crate) name_dims: u32,
    /// A `packed` structure or union.
    pub(crate) is_packed: bool,
}

/// LRM 6.22.1: whether two types match. Typedef names do not matter, and
/// `reg` is `logic`.
pub(crate) fn types_match(a: &Ty, b: &Ty) -> bool {
    let base = |t: &Ty| match t.base {
        Base::Reg => Base::Logic,
        b => b,
    };
    base(a) == base(b)
        && a.signed == b.signed
        && a.elem_width == b.elem_width
        && a.packed == b.packed
        && a.unpacked == b.unpacked
        && a.four_state == b.four_state
        && a.resizable == b.resizable
        && a.enum_origin == b.enum_origin
        && same_values(a, b)
        && (Arc::ptr_eq(&a.members, &b.members)
            || a.members.len() == b.members.len()
                && a.members.iter().zip(b.members.iter()).all(|(x, y)| {
                    x.name == y.name && x.offset == y.offset && types_match(&x.ty, &y.ty)
                }))
}

pub(crate) fn same_values(a: &Ty, b: &Ty) -> bool {
    Arc::ptr_eq(&a.enum_values, &b.enum_values) || a.enum_values == b.enum_values
}

pub(crate) fn dim_size((l, r): (i64, i64)) -> u32 {
    l.abs_diff(r).saturating_add(1).min(u64::from(u32::MAX)) as u32
}

impl Ty {
    /// A type of `base` with element width `width`.
    pub fn simple(base: Base, width: u32, signed: bool) -> Ty {
        Ty {
            base,
            signed,
            elem_width: width,
            packed: Vec::new(),
            unpacked: Vec::new(),
            members: Arc::default(),
            enum_values: Arc::default(),
            name: None,
            four_state: matches!(
                base,
                Base::Logic
                    | Base::Reg
                    | Base::Integer
                    | Base::Time
                    | Base::Struct
                    | Base::Union
                    | Base::Enum
            ),
            resizable: false,
            tag_width: 0,
            enum_origin: None,
            elem_name: None,
            name_dims: 0,
            is_packed: false,
        }
    }

    /// `logic [width-1:0]`, or scalar `logic` for width 1.
    pub fn logic(width: u32, signed: bool) -> Ty {
        let mut t = Ty::simple(Base::Logic, 1, signed);
        if width > 1 {
            t.packed.push((i64::from(width) - 1, 0));
        }
        t
    }

    /// `int`.
    pub fn int() -> Ty {
        Ty::simple(Base::Int, 32, true)
    }

    /// `integer`, the type of genvars and unsized literals.
    pub fn integer() -> Ty {
        Ty::simple(Base::Integer, 32, true)
    }

    /// Packed width in bits.
    pub fn width(&self) -> u32 {
        self.packed
            .iter()
            .fold(self.elem_width, |w, &d| w.saturating_mul(dim_size(d)))
    }

    /// Sizes of the unpacked dimensions, outermost first.
    pub fn unpacked_sizes(&self) -> Vec<u32> {
        self.unpacked.iter().map(|&d| dim_size(d)).collect()
    }

    /// Whether values are real numbers.
    pub fn is_real(&self) -> bool {
        matches!(self.base, Base::Real | Base::Shortreal)
    }

    /// Whether values are strings.
    pub fn is_string(&self) -> bool {
        self.base == Base::String
    }

    /// Integral types keep a bit vector value.
    pub fn is_integral(&self) -> bool {
        !self.is_real() && !self.is_string() && self.base != Base::Other
    }

    /// Whether this is an enum type itself, not an array over one.
    pub(crate) fn is_enum(&self) -> bool {
        self.base == Base::Enum
            && self.unpacked.is_empty()
            && self.elem_name.is_none()
            && self
                .enum_values
                .first()
                .is_some_and(|(_, v)| v.width() == self.width())
    }

    /// The type without its unpacked dimensions.
    pub fn element(&self) -> Ty {
        let mut t = self.clone();
        t.unpacked.clear();
        t
    }

    /// Range of the outermost packed dimension, or `[width-1:0]`.
    pub fn msb_lsb(&self) -> (i64, i64) {
        match self.packed.first() {
            Some(&d) => d,
            None => (i64::from(self.width()) - 1, 0),
        }
    }

    /// Type text in the style of slang: `logic signed[7:0]`, `int`,
    /// `logic[3:0]$[0:2]`, or the typedef name.
    pub fn display(&self) -> String {
        let mut s = match &self.name {
            Some(n) => n.clone(),
            None => {
                let base = match self.base {
                    Base::Logic | Base::Struct | Base::Union | Base::Enum => "logic",
                    Base::Bit => "bit",
                    Base::Reg => "reg",
                    Base::Byte => "byte",
                    Base::Shortint => "shortint",
                    Base::Int => "int",
                    Base::Longint => "longint",
                    Base::Integer => "integer",
                    Base::Time => "time",
                    Base::Real => "real",
                    Base::Shortreal => "shortreal",
                    Base::String => "string",
                    Base::Other => "void",
                };
                let atom = matches!(
                    self.base,
                    Base::Byte
                        | Base::Shortint
                        | Base::Int
                        | Base::Longint
                        | Base::Integer
                        | Base::Time
                );
                let mut s = base.to_string();
                if atom {
                    let default_signed = !matches!(self.base, Base::Time);
                    if self.signed != default_signed {
                        s.push_str(if self.signed { " signed" } else { " unsigned" });
                    }
                } else if self.signed {
                    s.push_str(" signed");
                }
                if matches!(self.base, Base::Struct | Base::Union | Base::Enum)
                    && self.packed.is_empty()
                {
                    let w = self.width();
                    if w > 1 {
                        s.push_str(&format!("[{}:0]", w - 1));
                    }
                }
                for (l, r) in &self.packed {
                    s.push_str(&format!("[{l}:{r}]"));
                }
                s
            }
        };
        for (l, r) in &self.unpacked {
            s.push_str(&format!("$[{l}:{r}]"));
        }
        s
    }
}

/// A constant value.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// Integral value.
    Logic(LogicVec),
    /// `real` value.
    Real(f64),
    /// `string` value.
    Str(String),
    /// Unpacked array, elements in declaration order.
    Array(Vec<Value>),
}

impl Value {
    /// Integral value as `i64`, when known and in range.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Logic(v) => v
                .to_i64()
                .or_else(|| v.to_u64().and_then(|u| i64::try_from(u).ok())),
            Value::Real(r) => Some(r.round() as i64),
            Value::Str(_) | Value::Array(_) => None,
        }
    }

    /// Text for dumps, following slang's integer formatting: 32-bit signed
    /// known values in plain decimal, others as sized literals in binary
    /// below 8 bits, decimal up to 32 bits and hex above.
    pub fn display(&self) -> String {
        match self {
            Value::Logic(v) => logic_text(v),
            Value::Real(r) => format!("{r}"),
            Value::Str(s) => format!("\"{s}\""),
            Value::Array(v) => {
                let items: Vec<String> = v.iter().map(Value::display).collect();
                format!("[{}]", items.join(","))
            }
        }
    }
}

/// [`Value::display`] of an integral value.
pub fn logic_text(v: &LogicVec) -> String {
    let w = v.width();
    let s = if v.is_signed() { "s" } else { "" };
    if let Some(n) = v.to_u64() {
        if w == 32 && v.is_signed() {
            return n.to_string();
        }
        let mut out = w.to_string();
        out.push('\'');
        out.push_str(s);
        let digits = |bits: u32| {
            let top = n.checked_ilog2().unwrap_or(0) / bits;
            let digit = move |i| (n >> (i * bits)) as u32 & ((1 << bits) - 1);
            let digits = (0..=top).rev().map(digit);
            digits.filter_map(|d| char::from_digit(d, 16))
        };
        match w {
            0..=7 => out.push('b'),
            8..=32 => out.push('d'),
            _ => out.push('h'),
        }
        match w {
            0..=7 => out.extend(digits(1)),
            8..=32 => out.push_str(&n.to_string()),
            _ => out.extend(digits(4)),
        }
        return out;
    }
    if w == 32 && v.is_signed() && v.is_known() {
        return v.to_decimal_string();
    }
    let strip = |digits: String| {
        let t = digits.trim_start_matches('0');
        if t.is_empty() {
            "0".to_string()
        } else {
            t.to_string()
        }
    };
    if w < 8 {
        return format!("{w}'{s}b{}", strip(v.to_binary_string()));
    }
    if !v.is_known() {
        let dec = v.to_decimal_string();
        if dec == "x" || dec == "z" {
            return format!("{w}'{s}d{dec}");
        }
        return format!("{w}'{s}h{}", strip(v.to_hex_string()).to_lowercase());
    }
    if w > 32 {
        return format!("{w}'{s}h{}", strip(v.to_hex_string()));
    }
    let dec = v.to_decimal_string();
    match dec.strip_prefix('-') {
        Some(abs) => format!("-{w}'{s}d{abs}"),
        None => format!("{w}'{s}d{dec}"),
    }
}
