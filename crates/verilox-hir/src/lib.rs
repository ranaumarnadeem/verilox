// SPDX-License-Identifier: Apache-2.0
//! HIR: definitions of a compilation, and typed access to their syntax

mod ast;
mod index;
mod table;

/// Helpers over syntax nodes that sibling crates use. Not part of the API.
#[doc(hidden)]
pub mod internal {
    use verilox_span::FileId;
    use verilox_syntax::{Parse, Preprocessed, SyntaxNode};

    pub use crate::ast::*;
    pub use crate::index::{with_stack, Index};
    pub use crate::table::Table;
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

    /// Name of the module that holds the values given for parameters.
    pub(crate) const PARAMETERS: &str = "<parameters>";

    /// Source text of the values given for parameters, as an instantiation
    /// with a line for each: names may be paths such as `u_core.g[1].DEPTH`.
    pub fn parameters_text(parameters: &[(String, String)]) -> String {
        let mut text = format!("module \\{PARAMETERS} ;\nx #(");
        for (i, (name, value)) in parameters.iter().enumerate() {
            let name: String = name.split_whitespace().collect();
            let end = if i > 0 { "," } else { "" };
            text.push_str(&format!("{end}\n.\\{name} ({value})"));
        }
        text.push_str("\n) x ();\nendmodule\n");
        text
    }

    /// The instantiation that [`parameters_text`] writes, if `lib` has it.
    pub fn parameters(lib: &Library) -> Option<&SyntaxNode> {
        lib.parameters.as_ref()
    }

    /// Indexes the definitions of all inputs.
    pub fn library(inputs: &[Input]) -> Library {
        Index::new(inputs).library()
    }
}

use std::collections::HashMap;
use std::sync::Arc;

use verilox_span::{FileId, Span};
use verilox_syntax::internal::below;
use verilox_syntax::{Expansion, SyntaxKind, SyntaxNode, SyntaxToken, TimeValue};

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
    /// The value of input ports that an instance leaves open, declared after
    /// `` `unconnected_drive``: true for `pull1`.
    pub unconnected_drive: Option<bool>,
    /// Unit and precision of the `` `timescale`` in effect at the declaration.
    pub timescale: Option<(TimeValue, TimeValue)>,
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
    /// Packages have a name space of their own (LRM 3.13).
    packages: HashMap<String, usize>,
    redefined: Vec<(Definition, Definition)>,
    parameters: Option<SyntaxNode>,
    // Last, so that it is dropped after the nodes.
    index: Index,
}

impl Library {
    /// Source location of a node: its first significant token.
    pub fn span(&self, node: &SyntaxNode) -> Option<Span> {
        let root = node.ancestors().last()?;
        let unit = self.units.iter().find(|u| u.root == root)?;
        let mut start = u32::from(node.text_range().start());
        for t in below(node.green()).filter_map(|e| e.into_token()) {
            if !SyntaxKind::from_raw(t.kind().0).is_trivia() {
                return unit.tokens.span_at(start);
            }
            start += u32::from(t.text_len());
        }
        None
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

    /// The definition named `name`: a module, interface or primitive before a
    /// package.
    pub fn find(&self, name: &str) -> Option<&Definition> {
        let i = self.by_name.get(name).or_else(|| self.packages.get(name))?;
        Some(&self.definitions[*i])
    }

    /// The package named `name`.
    pub fn find_package(&self, name: &str) -> Option<&Definition> {
        self.packages.get(name).map(|&i| &self.definitions[i])
    }

    /// Definitions in source files that a later one of the same name
    /// replaced, each with that later one.
    pub fn redefined(&self) -> &[(Definition, Definition)] {
        &self.redefined
    }

    /// Top-level nodes that are not design units: typedefs, parameters,
    /// functions and imports of the compilation-unit scope.
    pub fn unit_items(&self) -> impl Iterator<Item = SyntaxNode> + '_ {
        let of_unit = |k| {
            matches!(
                k,
                SyntaxKind::ModuleDecl
                    | SyntaxKind::InterfaceDecl
                    | SyntaxKind::PrimitiveDecl
                    | SyntaxKind::PackageDecl
            )
        };
        self.units.iter().flat_map(move |u| {
            u.root.children().filter(move |n| match n.kind() {
                SyntaxKind::Attribute => {
                    std::iter::successors(n.next_sibling(), |n| n.next_sibling())
                        .find(|n| n.kind() != SyntaxKind::Attribute)
                        .is_some_and(|n| !of_unit(n.kind()))
                }
                k => !of_unit(k),
            })
        })
    }
}
