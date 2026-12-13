// SPDX-License-Identifier: Apache-2.0
//! 4-state arbitrary-width values and constant evaluation

mod arith;
mod bit;
mod format;
mod literal;
mod logic;
mod logic_vec;
mod shape;
mod words;

pub use bit::Bit;
pub use literal::{parse_decimal, parse_literal, Base, Literal, LiteralError};
pub use logic_vec::LogicVec;

/// Widest value that literals, concatenation and replication produce, and
/// the widest packed type elaboration accepts (the limit slang uses).
pub const MAX_WIDTH: u32 = (1 << 24) - 1;
