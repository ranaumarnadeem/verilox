// SPDX-License-Identifier: Apache-2.0
use std::collections::HashMap;
use std::sync::Arc;

use verilox_span::internal::on_large_stack;
use verilox_span::{FileId, Span};
use verilox_syntax::internal::{deep, green, DeepTree, GreenNode};
use verilox_syntax::{EventKind, Expansion, Preprocessed, SyntaxKind, SyntaxNode};

use crate::internal::{name_of, Input};
use crate::{DefKind, Definition, Library, Unit};

/// Where the tokens of a file come from. Tree tokens are the preprocessed
/// tokens in order, so their offsets map one to one.
#[derive(Debug)]
pub(crate) struct Tokens {
    starts: Vec<u32>,
    spans: Vec<Span>,
    /// Tokens produced by macro expansions, by index, with the outermost
    /// expansion that produced them.
    expanded: Vec<(u32, u32)>,
    expansions: Vec<Expansion>,
}

impl Tokens {
    fn new(pp: &Preprocessed) -> Tokens {
        let mut starts = Vec::with_capacity(pp.tokens.len());
        let mut offset = 0u32;
        for t in &pp.tokens {
            starts.push(offset);
            offset = offset.saturating_add(t.span.len() as u32);
        }
        let outermost = |mut e: usize| {
            while let Some(p) = pp.expansions.get(e).and_then(|x| x.parent) {
                e = p.index();
            }
            e as u32
        };
        let expanded = pp
            .tokens
            .iter()
            .enumerate()
            .filter_map(|(i, t)| Some((i as u32, outermost(t.expansion?.index()))))
            .collect();
        Tokens {
            starts,
            spans: pp.tokens.iter().map(|t| t.span).collect(),
            expanded,
            expansions: pp.expansions.clone(),
        }
    }

    fn index_at(&self, offset: u32) -> Option<usize> {
        self.starts.binary_search(&offset).ok()
    }

    pub(crate) fn span_at(&self, offset: u32) -> Option<Span> {
        self.spans.get(self.index_at(offset)?).copied()
    }

    pub(crate) fn expansion_at(&self, offset: u32) -> Option<&Expansion> {
        let i = self.index_at(offset)? as u32;
        let k = self.expanded.binary_search_by_key(&i, |&(t, _)| t).ok()?;
        self.expansions.get(self.expanded[k].1 as usize)
    }
}

#[derive(Clone, Debug)]
struct File {
    file: FileId,
    library: bool,
    green: GreenNode,
    tokens: Arc<Tokens>,
    states: HashMap<u32, (String, bool)>,
    // Last, so that it is dropped after `green`.
    deep: DeepTree,
}

/// What a [`Library`] is made from. Unlike the library it holds no syntax
/// nodes, so threads can share it.
#[derive(Clone, Debug, Default)]
pub struct Index {
    files: Arc<[File]>,
}

impl Index {
    /// Indexes the tokens and directives of all inputs.
    pub fn new(inputs: &[Input]) -> Index {
        let files = inputs.iter().map(|input| {
            let green = green(input.parse);
            let tokens = Tokens::new(input.pp);
            File {
                file: input.file,
                library: input.library,
                green: green.clone(),
                states: directive_states(green, &tokens, input.pp),
                tokens: Arc::new(tokens),
                deep: deep(input.parse).clone(),
            }
        });
        Index {
            files: files.collect(),
        }
    }

    /// Opens the syntax trees and finds their definitions. A later
    /// definition of the same name replaces an earlier one, except that
    /// source files win over library files.
    pub fn library(&self) -> Library {
        let mut lib = Library {
            index: self.clone(),
            ..Library::default()
        };
        for f in self.files.iter() {
            let root = SyntaxNode::new_root(f.green.clone());
            for node in root.children() {
                let kind = match node.kind() {
                    SyntaxKind::ModuleDecl => DefKind::Module,
                    SyntaxKind::InterfaceDecl => DefKind::Interface,
                    SyntaxKind::PrimitiveDecl => DefKind::Primitive,
                    SyntaxKind::PackageDecl => DefKind::Package,
                    _ => continue,
                };
                let Some(name) = name_of(&node) else {
                    continue;
                };
                let start = u32::from(node.text_range().start());
                let (default_nettype, celldefine) = f
                    .states
                    .get(&start)
                    .cloned()
                    .unwrap_or_else(|| ("wire".to_string(), false));
                let def = Definition {
                    name: name.clone(),
                    kind,
                    node,
                    file: f.file,
                    default_nettype,
                    celldefine,
                    library: f.library,
                };
                match lib.by_name.get(&name) {
                    Some(&i) if !lib.definitions[i].library && f.library => {}
                    Some(&i) => lib.definitions[i] = def,
                    None => {
                        lib.by_name.insert(name, lib.definitions.len());
                        lib.definitions.push(def);
                    }
                }
            }
            lib.units.push(Unit {
                file: f.file,
                root,
                library: f.library,
                tokens: Arc::clone(&f.tokens),
            });
        }
        lib
    }
}

/// Runs `f` on `lib`, or when a tree nests deeply, on a large stack with the
/// library opened again, because syntax nodes cannot cross threads.
pub fn with_stack<T: Send>(lib: &Library, f: impl Fn(&Library) -> T + Sync) -> T {
    let index = &lib.index;
    if index.files.iter().any(|f| f.deep.is_deep()) {
        on_large_stack(|| f(&index.library()))
    } else {
        f(lib)
    }
}

/// `` `default_nettype`` and `` `celldefine`` state at the first token of
/// each top-level declaration, keyed by the declaration's text offset.
fn directive_states(
    root: &GreenNode,
    tokens: &Tokens,
    pp: &Preprocessed,
) -> HashMap<u32, (String, bool)> {
    let mut events = pp.events.iter().peekable();
    let mut nettype = "wire".to_string();
    let mut celldefine = false;
    let mut out = HashMap::new();
    let mut start = 0u32;
    for child in root.children() {
        let at = start;
        start = start.saturating_add(u32::from(child.text_len()));
        if child.as_node().is_none() {
            continue;
        }
        let Some(index) = tokens.starts.partition_point(|&s| s <= at).checked_sub(1) else {
            continue;
        };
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
        out.entry(at)
            .or_insert_with(|| (nettype.clone(), celldefine));
    }
    out
}
