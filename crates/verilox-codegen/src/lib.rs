// SPDX-License-Identifier: Apache-2.0
//! Verilog output: exact reprint of the syntax tree, normalized source, and
//! the elaborated design as Verilog

mod elab_emit;
mod emit;
mod printer;

use verilox_span::FileId;
use verilox_syntax::{Parse, Preprocessed};

pub use elab_emit::emit_elaborated;
pub use emit::emit;

/// The file as written, rebuilt from its syntax tree byte for byte.
pub fn reprint(parse: &Parse, pp: &Preprocessed, file: FileId) -> String {
    parse.original_text(pp, file)
}
