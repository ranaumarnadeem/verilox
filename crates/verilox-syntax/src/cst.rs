// SPDX-License-Identifier: Apache-2.0
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use rowan::{GreenNode, GreenNodeData, GreenToken, GreenTokenData, NodeOrToken};
use verilox_diag::{Code, Diagnostic};
use verilox_span::internal::drop_on_large_stack;
use verilox_span::{FileId, SourceDb, Span};

use crate::kind::SyntaxKind;
use crate::parser::{self, Event, Input, Parser};
use crate::preprocess::{EventKind, Preprocessed, Role};

/// The rowan language of verilox syntax trees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Verilog {}

impl rowan::Language for Verilog {
    type Kind = SyntaxKind;

    fn kind_from_raw(raw: rowan::SyntaxKind) -> SyntaxKind {
        SyntaxKind::from_raw(raw.0)
    }

    fn kind_to_raw(kind: SyntaxKind) -> rowan::SyntaxKind {
        rowan::SyntaxKind(kind as u16)
    }
}

/// Node of a verilox syntax tree.
pub type SyntaxNode = rowan::SyntaxNode<Verilog>;
/// Token of a verilox syntax tree.
pub type SyntaxToken = rowan::SyntaxToken<Verilog>;
/// Node or token of a verilox syntax tree.
pub type SyntaxElement = rowan::SyntaxElement<Verilog>;

/// Parser settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParseOptions {
    /// Report verification constructs as errors instead of skipping them.
    pub strict: bool,
}

/// A lossless syntax tree over a preprocessed token stream, with the
/// parser's diagnostics.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Parse {
    green: GreenNode,
    /// Syntax errors, notes on kept non-synthesizable constructs and
    /// warnings on skipped verification constructs.
    pub diagnostics: Vec<Diagnostic>,
    // Last, so that it is dropped after `green`.
    deep: DeepTree,
}

/// How deep a tree may nest and still be freed on the caller's stack.
const SHALLOW: usize = 256;

/// Frees a tree that nests deeply without needing the caller's stack. Holds
/// it for that, so whoever has one drops it after the nodes.
#[derive(Clone, Debug)]
pub struct DeepTree(Option<GreenNode>);

impl Drop for DeepTree {
    fn drop(&mut self) {
        if let Some(green) = self.0.take() {
            drop_on_large_stack(green);
        }
    }
}

fn cst_kind(kind: SyntaxKind, role: Role) -> SyntaxKind {
    match role {
        Role::Significant | Role::Trivia => kind,
        Role::Directive => SyntaxKind::DirectiveTrivia,
        Role::Inactive => SyntaxKind::InactiveTrivia,
        Role::MacroUse => SyntaxKind::MacroUseTrivia,
    }
}

/// Parses a preprocessed token stream. Every token of the stream becomes a
/// token of the tree, in order.
pub fn parse(db: &SourceDb, pp: &Preprocessed, options: &ParseOptions) -> Parse {
    let significant = (0..).zip(&pp.tokens);
    let significant: Vec<u32> = significant
        .filter(|(_, t)| t.role == Role::Significant && t.kind != SyntaxKind::Unknown)
        .map(|(i, _)| i)
        .collect();
    let kind = |&i: &u32| pp.tokens[i as usize].kind;
    let end = db.file(pp.main).text().len();
    let input = Input {
        kinds: significant.iter().map(kind).collect(),
        numbers: &significant,
        pp,
        db,
        eof: Span::new(pp.main, end, end),
    };
    let mut p = Parser::new(&input, options.strict);
    parser::source_file(&mut p);
    let (events, mut diagnostics) = (p.events, p.diags);
    drop(input);
    let (green, depth) = build(db, pp, &significant, events);
    resetall_inside(&green, pp, &mut diagnostics);
    let deep = DeepTree((depth > SHALLOW).then(|| green.clone()));
    Parse {
        green,
        diagnostics,
        deep,
    }
}

/// LRM 22.3: `` `resetall`` is not allowed inside a design element.
fn resetall_inside(green: &GreenNode, pp: &Preprocessed, out: &mut Vec<Diagnostic>) {
    let at: Vec<(usize, Span)> = pp
        .events
        .iter()
        .filter(|e| e.kind == EventKind::ResetAll)
        .filter_map(|e| {
            let i = (0..e.token)
                .rev()
                .find(|&i| pp.tokens.get(i).is_some_and(|t| t.span == e.span))?;
            Some((i, e.span))
        })
        .collect();
    if at.is_empty() {
        return;
    }
    let root = crate::SyntaxNode::new_root(green.clone());
    let tokens: Vec<_> = root
        .descendants_with_tokens()
        .filter_map(|t| t.into_token())
        .collect();
    for (i, span) in at {
        let inside = tokens.get(i).is_some_and(|t| {
            t.parent_ancestors().any(|n| {
                matches!(
                    n.kind(),
                    SyntaxKind::ModuleDecl
                        | SyntaxKind::InterfaceDecl
                        | SyntaxKind::PackageDecl
                        | SyntaxKind::PrimitiveDecl
                        | SyntaxKind::ConfigDecl
                )
            })
        });
        if inside {
            out.push(Diagnostic::new(
                Code::ResetAll,
                span,
                "`resetall inside a design element",
            ));
        }
    }
}

type GreenElement = NodeOrToken<GreenNode, GreenToken>;

fn mix(hash: u64, word: u64) -> u64 {
    (hash.rotate_left(5) ^ word).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95)
}

fn token_hash(kind: SyntaxKind, text: &str) -> u64 {
    let mut hash = mix(kind as u64, text.len() as u64);
    let (words, tail) = text.as_bytes().as_chunks::<8>();
    for w in words {
        hash = mix(hash, u64::from_le_bytes(*w));
    }
    if !tail.is_empty() {
        hash = mix(hash, tail.iter().fold(0, |w, &b| w << 8 | u64::from(b)));
    }
    hash
}

fn same_children(node: &GreenNode, children: &[(u64, GreenElement)]) -> bool {
    node.children().len() == children.len()
        && node
            .children()
            .zip(children)
            .all(|(a, (_, b))| match (a, b) {
                (NodeOrToken::Node(a), NodeOrToken::Node(b)) => std::ptr::eq(a, &**b),
                (NodeOrToken::Token(a), NodeOrToken::Token(b)) => std::ptr::eq(a, &**b),
                _ => false,
            })
}

/// Hasher for keys that are already hashes.
#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = mix(self.0, u64::from(b));
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }

    // The multiplications in `mix` leave the low bits weak; the table
    // indexes by them.
    fn finish(&self) -> u64 {
        self.0.rotate_left(26)
    }
}

type Cache<T> = HashMap<u64, T, BuildHasherDefault<KeyHasher>>;

// Builds green nodes bottom-up, sharing equal tokens and equal small nodes
// like rowan's `GreenNodeBuilder`. Its cache rehashes whole subtrees when it
// grows, which is quadratic in the depth of chains such as `a+b+c+...`; here
// every hash is computed once, from the hashes of the children.
#[derive(Default)]
struct Builder {
    parents: Vec<(SyntaxKind, usize)>,
    children: Vec<(u64, GreenElement)>,
    tokens: Cache<GreenToken>,
    nodes: Cache<GreenNode>,
}

impl Builder {
    fn token(&mut self, kind: SyntaxKind, text: &str) {
        let raw = rowan::SyntaxKind(kind as u16);
        let hash = token_hash(kind, text);
        let token = match self.tokens.entry(hash) {
            Entry::Occupied(e) if e.get().kind() == raw && e.get().text() == text => {
                e.get().clone()
            }
            Entry::Occupied(_) => GreenToken::new(raw, text),
            Entry::Vacant(e) => e.insert(GreenToken::new(raw, text)).clone(),
        };
        self.children.push((hash, NodeOrToken::Token(token)));
    }

    fn start_node(&mut self, kind: SyntaxKind) {
        self.parents.push((kind, self.children.len()));
    }

    fn finish_node(&mut self) {
        let Some((kind, first)) = self.parents.pop() else {
            return;
        };
        let raw = rowan::SyntaxKind(kind as u16);
        let children = &self.children[first..];
        let hash = if children.len() <= 3 && children.iter().all(|(h, _)| *h != 0) {
            children.iter().fold(kind as u64, |h, (c, _)| mix(h, *c))
        } else {
            0
        };
        let new_node = |children: &mut Vec<(u64, GreenElement)>| {
            GreenNode::new(raw, children.drain(first..).map(|(_, e)| e))
        };
        let node = if hash == 0 {
            new_node(&mut self.children)
        } else {
            match self.nodes.entry(hash) {
                Entry::Occupied(e)
                    if e.get().kind() == raw && same_children(e.get(), &self.children[first..]) =>
                {
                    self.children.truncate(first);
                    e.get().clone()
                }
                Entry::Occupied(_) => new_node(&mut self.children),
                Entry::Vacant(e) => e.insert(new_node(&mut self.children)).clone(),
            }
        };
        self.children.push((hash, NodeOrToken::Node(node)));
    }

    fn finish(mut self) -> GreenNode {
        while !self.parents.is_empty() {
            self.finish_node();
        }
        if let [(_, NodeOrToken::Node(root))] = self.children.as_slice() {
            return root.clone();
        }
        let children = self.children.drain(..).map(|(_, e)| e);
        GreenNode::new(rowan::SyntaxKind(SyntaxKind::SourceFile as u16), children)
    }
}

fn build(
    db: &SourceDb,
    pp: &Preprocessed,
    significant: &[u32],
    mut events: Vec<Event>,
) -> (GreenNode, usize) {
    let mut b = Builder::default();
    let mut next_pp = 0usize;
    let mut next_sig = 0usize;
    let mut depth = 0usize;
    let mut deepest = 0usize;
    let mut chain = Vec::new();

    let emit = |b: &mut Builder, i: usize| {
        let t = &pp.tokens[i];
        b.token(cst_kind(t.kind, t.role), db.text(t.span));
    };
    let flush = |b: &mut Builder, next_pp: &mut usize, upto: usize| {
        while *next_pp < upto {
            emit(b, *next_pp);
            *next_pp += 1;
        }
    };

    for i in 0..events.len() {
        match std::mem::replace(&mut events[i], Event::Tombstone) {
            Event::Start {
                kind,
                forward_parent,
            } => {
                chain.clear();
                chain.push(kind);
                let mut idx = i;
                let mut fp = forward_parent;
                while let Some(offset) = fp {
                    idx += offset.get() as usize;
                    fp = match events
                        .get_mut(idx)
                        .map(|e| std::mem::replace(e, Event::Tombstone))
                    {
                        Some(Event::Start {
                            kind,
                            forward_parent,
                        }) => {
                            chain.push(kind);
                            forward_parent
                        }
                        _ => None,
                    };
                }
                for &kind in chain.iter().rev() {
                    if depth > 0 {
                        let next = significant.get(next_sig);
                        let upto = next.map_or(pp.tokens.len(), |&i| i as usize);
                        flush(&mut b, &mut next_pp, upto);
                    }
                    b.start_node(kind);
                    depth += 1;
                }
                deepest = deepest.max(depth);
            }
            Event::Finish => {
                if depth == 1 {
                    flush(&mut b, &mut next_pp, pp.tokens.len());
                }
                if depth > 0 {
                    b.finish_node();
                    depth -= 1;
                }
            }
            Event::Token => {
                if let Some(&idx) = significant.get(next_sig) {
                    let idx = idx as usize;
                    flush(&mut b, &mut next_pp, idx);
                    emit(&mut b, idx);
                    next_pp = idx + 1;
                    next_sig += 1;
                }
            }
            Event::Tombstone => {}
        }
    }
    if events.is_empty() {
        b.start_node(SyntaxKind::SourceFile);
        depth = 1;
    }
    while depth > 0 {
        if depth == 1 {
            flush(&mut b, &mut next_pp, pp.tokens.len());
        }
        b.finish_node();
        depth -= 1;
    }
    (b.finish(), deepest)
}

impl Parse {
    pub(crate) fn green(&self) -> &GreenNode {
        &self.green
    }

    pub(crate) fn deep(&self) -> &DeepTree {
        &self.deep
    }

    /// Root of the tree.
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }

    /// Text of `file` rebuilt from the tree: every token that is not
    /// expanded macro text. Equal to the file text.
    pub fn original_text(&self, pp: &Preprocessed, file: FileId) -> String {
        let tokens = self
            .syntax()
            .descendants_with_tokens()
            .filter_map(|e| e.into_token());
        let mut out = String::new();
        for (tok, pt) in tokens.zip(&pp.tokens) {
            if pt.expansion.is_none() && pt.span.file == file {
                out.push_str(tok.text());
            }
        }
        out
    }

    /// One line per node: its kind, and its significant text when short.
    pub fn debug_tree(&self) -> String {
        let mut out = String::new();
        dump(&self.syntax(), 0, &mut out);
        out
    }
}

/// Every green node and token below `node`, in source order.
pub fn below(
    node: &GreenNodeData,
) -> impl Iterator<Item = NodeOrToken<&GreenNodeData, &GreenTokenData>> {
    let mut open = vec![node.children()];
    std::iter::from_fn(move || loop {
        match open.last_mut()?.next() {
            Some(child) => {
                if let NodeOrToken::Node(n) = child {
                    open.push(n.children());
                }
                return Some(child);
            }
            None => {
                open.pop();
            }
        }
    })
}

/// Significant text of a node, tokens separated by single spaces where the
/// source had whitespace.
pub fn node_text(node: &SyntaxNode) -> String {
    green_text(node.green())
}

/// [`node_text`] of a green node.
pub fn green_text(node: &GreenNodeData) -> String {
    let mut out = String::new();
    let mut space = false;
    for t in below(node).filter_map(NodeOrToken::into_token) {
        let kind = SyntaxKind::from_raw(t.kind().0);
        if kind.is_trivia() || kind == SyntaxKind::Unknown {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push_str(t.text());
    }
    out
}

fn dump(node: &SyntaxNode, depth: usize, out: &mut String) {
    out.push_str(&"  ".repeat(depth));
    out.push_str(node.kind().name());
    let text = node_text(node);
    if !text.is_empty() && text.len() <= 60 {
        out.push_str(" `");
        out.push_str(&text);
        out.push('`');
    }
    out.push('\n');
    for child in node.children() {
        dump(&child, depth + 1, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preprocess::{preprocess, Options};

    fn tree(src: &str) -> (Parse, String) {
        let mut db = SourceDb::new();
        let f = db.add("t.sv", src);
        let pp = preprocess(&mut db, f, &Options::default());
        let p = parse(&db, &pp, &ParseOptions::default());
        let text = p.original_text(&pp, f);
        (p, text)
    }

    #[test]
    fn minimal_module() {
        let src = "// c\nmodule m; endmodule\n";
        let (p, text) = tree(src);
        assert_eq!(text, src);
        assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    }
}
