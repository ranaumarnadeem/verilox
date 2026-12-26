// SPDX-License-Identifier: Apache-2.0
//! HIR: definitions of a compilation, and typed access to their syntax

mod ast;
mod index;

/// Helpers over syntax nodes that sibling crates use. Not part of the API.
#[doc(hidden)]
pub mod internal {
    use verilox_span::FileId;
    use verilox_syntax::{Parse, Preprocessed};

    pub use crate::ast::*;
    pub use crate::index::{with_stack, Index};
    use crate::Library;

    /// A parsed file handed to [`library`].
    pub struct Input<'a> {
        /// The file.
        pub file: FileId,
        /// Its preprocessed tokens.
        pub pp: &'a Preprocessed,
        /// Its syntax tree.
        pub parse: &'a Parse,
        /// Whether the file is a library file.
        pub library: bool,
    }

    /// Indexes the definitions of all inputs.
    pub fn library(inputs: &[Input]) -> Library {
        Index::new(inputs).library()
    }
}

use std::collections::HashMap;
use std::sync::Arc;

use verilox_span::{FileId, Span};
use verilox_syntax::{Expansion, SyntaxKind, SyntaxNode, SyntaxToken};

use index::{Index, Tokens};

/// Kind of a design unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DefKind {
    /// `module` or `macromodule`.
    Module,
    /// `interface`.
    Interface,
    /// User-defined primitive.
    Primitive,
    /// `package`.
    Package,
}

/// A module, interface, primitive or package declaration.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Definition {
    /// Declared name.
    pub name: String,
    /// Kind of unit.
    pub kind: DefKind,
    /// The declaration node.
    pub node: SyntaxNode,
    /// File the declaration starts in.
    pub file: FileId,
    /// `` `default_nettype`` in effect at the declaration: a net type or `none`.
    pub default_nettype: String,
    /// Declared between `` `celldefine`` and `` `endcelldefine``.
    pub celldefine: bool,
    /// Comes from a library file (`-v`): resolves instances, never a top.
    pub library: bool,
}

/// One parsed source file of a compilation.
#[derive(Clone, Debug)]
pub struct Unit {
    /// The file.
    pub file: FileId,
    /// Root of its syntax tree.
    pub root: SyntaxNode,
    /// Whether the file is a library file.
    pub library: bool,
    tokens: Arc<Tokens>,
}

/// Every definition of a compilation, by name.
#[derive(Clone, Debug, Default)]
pub struct Library {
    /// Source files in order.
    pub units: Vec<Unit>,
    /// Definitions in source order.
    pub definitions: Vec<Definition>,
    by_name: HashMap<String, usize>,
    // Last, so that it is dropped after the nodes.
    index: Index,
}

impl Library {
    /// Source location of a node: its first significant token.
    pub fn span(&self, node: &SyntaxNode) -> Option<Span> {
        let root = node.ancestors().last()?;
        let unit = self.units.iter().find(|u| u.root == root)?;
        let tok = node
            .descendants_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| !t.kind().is_trivia())?;
        unit.tokens.span_at(u32::from(tok.text_range().start()))
    }

    /// Index in [`Library::units`] of the file a node belongs to.
    pub fn unit_of(&self, node: &SyntaxNode) -> Option<usize> {
        let root = node.ancestors().last()?;
        self.units.iter().position(|u| u.root == root)
    }

    /// Source location of a node of unit `unit`, found from where the node
    /// starts. Unlike [`Library::span`] it does not walk the tree, so it
    /// stays cheap for nodes deep in long expressions.
    pub fn span_in(&self, unit: usize, node: &SyntaxNode) -> Option<Span> {
        let u = self.units.get(unit)?;
        u.tokens
            .span_at(u32::from(node.text_range().start()))
            .or_else(|| self.span(node))
    }

    /// Source location of a token.
    pub fn token_span(&self, tok: &SyntaxToken) -> Option<Span> {
        let root = tok.parent_ancestors().last()?;
        let unit = self.units.iter().find(|u| u.root == root)?;
        unit.tokens.span_at(u32::from(tok.text_range().start()))
    }

    /// The outermost macro expansion that produced a token, or `None` for
    /// text written in a source file. The text of a macro argument lies
    /// inside the expansion's `use_span`.
    pub fn token_expansion(&self, tok: &SyntaxToken) -> Option<&Expansion> {
        let root = tok.parent_ancestors().last()?;
        let unit = self.units.iter().find(|u| u.root == root)?;
        unit.tokens
            .expansion_at(u32::from(tok.text_range().start()))
    }

    /// The definition named `name`.
    pub fn find(&self, name: &str) -> Option<&Definition> {
        self.by_name.get(name).map(|&i| &self.definitions[i])
    }

    /// Top-level nodes that are not design units: typedefs, parameters,
    /// functions and imports of the compilation-unit scope.
    pub fn unit_items(&self) -> impl Iterator<Item = SyntaxNode> + '_ {
        self.units.iter().flat_map(|u| {
            u.root.children().filter(|n| {
                !matches!(
                    n.kind(),
                    SyntaxKind::ModuleDecl
                        | SyntaxKind::InterfaceDecl
                        | SyntaxKind::PrimitiveDecl
                        | SyntaxKind::PackageDecl
                )
            })
        })
    }
}
