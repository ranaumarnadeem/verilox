// SPDX-License-Identifier: Apache-2.0
//! Preprocessor, lexer, parser and CST for verilox

mod cst;
mod keywords;
mod kind;
mod lexer;
mod parser;
mod preprocess;

pub use cst::{
    node_text, parse, Parse, ParseOptions, SyntaxElement, SyntaxNode, SyntaxToken, Verilog,
};
pub use keywords::KeywordVersion;
pub use kind::SyntaxKind;
pub use lexer::{is_directive_name, lex, Lexed, Lexer, Token};
pub use preprocess::{
    preprocess, Define, Event, EventKind, Expansion, ExpansionId, Options, PpToken, Preprocessed,
    Role, TimeUnit, TimeValue,
};
