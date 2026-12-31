// SPDX-License-Identifier: Apache-2.0
//! Verilog output: exact reprint of the syntax tree, normalized source, and
//! the elaborated design as Verilog or as RTLIL for Yosys

mod elab_emit;
mod emit;
mod names;
mod printer;
mod rtlil;
mod unsupported;

use verilox_span::FileId;
use verilox_syntax::{Parse, Preprocessed};

pub use elab_emit::{emit_elaborated, Verilog};
pub use emit::emit;
pub use rtlil::{emit_rtlil, emit_rtlil_with_sources, Rtlil};

/// The file as written, rebuilt from its syntax tree byte for byte.
pub fn reprint(parse: &Parse, pp: &Preprocessed, file: FileId) -> String {
    parse.original_text(pp, file)
}

/// Items that sibling crates use. Not part of the API.
#[doc(hidden)]
pub mod internal {
    pub use crate::elab_emit::{
        attribute_text, param_text, ItemText, Modules, Parts, PortValue, SignalText,
    };
    pub use crate::names::{closed_ident, MARKS};
}
