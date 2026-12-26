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
pub use preprocess::{
    preprocess, preprocess_all, Define, Event, EventKind, Expansion, ExpansionId, Options,
    Preprocessed, TimeUnit, TimeValue,
};

/// Items that sibling crates and tests use. Not part of the API.
#[doc(hidden)]
pub mod internal {
    pub use crate::cst::DeepTree;
    pub use crate::lexer::{lex, Lexed, Lexer, Token};
    pub use crate::preprocess::{PpToken, Role};
    pub use rowan::{GreenNode, GreenNodeData, TextRange};

    /// The tree without its node handles, which unlike them may cross
    /// threads.
    pub fn green(parse: &crate::Parse) -> &GreenNode {
        parse.green()
    }

    /// What frees the tree when it nests deeply.
    pub fn deep(parse: &crate::Parse) -> &DeepTree {
        parse.deep()
    }

    /// A node found again by kind and range in the tree it came from, which
    /// unlike the node may cross threads.
    pub type SyntaxNodePtr = rowan::ast::SyntaxNodePtr<crate::Verilog>;
}
