// SPDX-License-Identifier: Apache-2.0
//! HIR: definitions of a compilation, and typed access to their syntax

mod ast;

/// Helpers over syntax nodes that sibling crates use. Not part of the API.
#[doc(hidden)]
pub mod internal {
    use verilox_span::FileId;
    use verilox_syntax::{Parse, Preprocessed};

    pub use crate::ast::*;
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
        Library::build(inputs)
    }
}

use std::collections::HashMap;

use verilox_span::{FileId, Span};
use verilox_syntax::{EventKind, Expansion, Preprocessed, SyntaxKind, SyntaxNode, SyntaxToken};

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
    starts: Vec<u32>,
    spans: Vec<Span>,
    /// Tokens produced by macro expansions, by index, with the outermost
    /// expansion that produced them.
    expanded: Vec<(u32, u32)>,
    expansions: Vec<Expansion>,
}

impl Unit {
    /// Index of the tree token starting at `offset`. Tree tokens are the
    /// preprocessed tokens in order, so offsets map one to one.
    fn index_at(&self, offset: u32) -> Option<usize> {
        self.starts.binary_search(&offset).ok()
    }

    fn span_at(&self, offset: u32) -> Option<Span> {
        self.spans.get(self.index_at(offset)?).copied()
    }
}

/// Every definition of a compilation, by name.
#[derive(Clone, Debug, Default)]
pub struct Library {
    /// Source files in order.
    pub units: Vec<Unit>,
    /// Definitions in source order.
    pub definitions: Vec<Definition>,
    by_name: HashMap<String, usize>,
}

impl Library {
    /// Indexes the definitions of all inputs. A later definition of the same
    /// name replaces an earlier one, except that source files win over
    /// library files.
    fn build(inputs: &[internal::Input]) -> Library {
        let mut lib = Library::default();
        for input in inputs {
            let root = input.parse.syntax();
            let states = directive_states(&root, input.pp);
            let mut starts = Vec::with_capacity(input.pp.tokens.len());
            let mut offset = 0u32;
            for t in &input.pp.tokens {
                starts.push(offset);
                offset = offset.saturating_add(t.span.len() as u32);
            }
            let outermost = |mut e: usize| {
                while let Some(p) = input.pp.expansions.get(e).and_then(|x| x.parent) {
                    e = p.index();
                }
                e as u32
            };
            let expanded = input
                .pp
                .tokens
                .iter()
                .enumerate()
                .filter_map(|(i, t)| Some((i as u32, outermost(t.expansion?.index()))))
                .collect();
            lib.units.push(Unit {
                file: input.file,
                root: root.clone(),
                library: input.library,
                starts,
                spans: input.pp.tokens.iter().map(|t| t.span).collect(),
                expanded,
                expansions: input.pp.expansions.clone(),
            });
            for node in root.children() {
                let kind = match node.kind() {
                    SyntaxKind::ModuleDecl => DefKind::Module,
                    SyntaxKind::InterfaceDecl => DefKind::Interface,
                    SyntaxKind::PrimitiveDecl => DefKind::Primitive,
                    SyntaxKind::PackageDecl => DefKind::Package,
                    _ => continue,
                };
                let Some(name) = ast::name_of(&node) else {
                    continue;
                };
                let start = u32::from(node.text_range().start());
                let (default_nettype, celldefine) = states
                    .get(&start)
                    .cloned()
                    .unwrap_or_else(|| ("wire".to_string(), false));
                let def = Definition {
                    name: name.clone(),
                    kind,
                    node,
                    file: input.file,
                    default_nettype,
                    celldefine,
                    library: input.library,
                };
                match lib.by_name.get(&name) {
                    Some(&i) if !lib.definitions[i].library && input.library => {}
                    Some(&i) => lib.definitions[i] = def,
                    None => {
                        lib.by_name.insert(name, lib.definitions.len());
                        lib.definitions.push(def);
                    }
                }
            }
        }
        lib
    }

    /// Source location of a node: its first significant token.
    pub fn span(&self, node: &SyntaxNode) -> Option<Span> {
        let root = node.ancestors().last()?;
        let unit = self.units.iter().find(|u| u.root == root)?;
        let tok = node
            .descendants_with_tokens()
            .filter_map(|e| e.into_token())
            .find(|t| !t.kind().is_trivia())?;
        unit.span_at(u32::from(tok.text_range().start()))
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
        u.span_at(u32::from(node.text_range().start()))
            .or_else(|| self.span(node))
    }

    /// Source location of a token.
    pub fn token_span(&self, tok: &SyntaxToken) -> Option<Span> {
        let root = tok.parent_ancestors().last()?;
        let unit = self.units.iter().find(|u| u.root == root)?;
        unit.span_at(u32::from(tok.text_range().start()))
    }

    /// The outermost macro expansion that produced a token, or `None` for
    /// text written in a source file. The text of a macro argument lies
    /// inside the expansion's `use_span`.
    pub fn token_expansion(&self, tok: &SyntaxToken) -> Option<&Expansion> {
        let root = tok.parent_ancestors().last()?;
        let unit = self.units.iter().find(|u| u.root == root)?;
        let i = unit.index_at(u32::from(tok.text_range().start()))? as u32;
        let k = unit.expanded.binary_search_by_key(&i, |&(t, _)| t).ok()?;
        unit.expansions.get(unit.expanded[k].1 as usize)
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

/// `` `default_nettype`` and `` `celldefine`` state at the first token of
/// each top-level declaration, keyed by the declaration's text offset.
fn directive_states(root: &SyntaxNode, pp: &Preprocessed) -> HashMap<u32, (String, bool)> {
    let starts: Vec<u32> = root
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .map(|t| u32::from(t.text_range().start()))
        .collect();
    let mut items: Vec<(usize, u32)> = root
        .children()
        .filter_map(|n| {
            let start = u32::from(n.text_range().start());
            let index = starts.partition_point(|&s| s <= start).checked_sub(1)?;
            Some((index, start))
        })
        .collect();
    items.sort_unstable();
    let mut events = pp.events.iter().peekable();
    let mut nettype = "wire".to_string();
    let mut celldefine = false;
    let mut out = HashMap::new();
    for (index, start) in items {
        while let Some(e) = events.next_if(|e| e.token <= index) {
            match &e.kind {
                EventKind::DefaultNettype(n) => nettype = n.clone(),
                EventKind::ResetAll => {
                    nettype = "wire".to_string();
                    celldefine = false;
                }
                EventKind::CellDefine => celldefine = true,
                EventKind::EndCellDefine => celldefine = false,
                _ => {}
            }
        }
        out.entry(start)
            .or_insert_with(|| (nettype.clone(), celldefine));
    }
    out
}
