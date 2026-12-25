// SPDX-License-Identifier: Apache-2.0
//! Typed access to syntax nodes.

use verilox_syntax::internal::{GreenNodeData, TextRange};
use verilox_syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

// Every node handle is an allocation, so these helpers search the green
// tree and make a handle only for what they return.

fn is_significant(kind: SyntaxKind) -> bool {
    !kind.is_trivia() && kind != SyntaxKind::Unknown
}

/// Kind and text of the direct tokens that are not trivia.
fn green_tokens(node: &GreenNodeData) -> impl Iterator<Item = (SyntaxKind, &str)> {
    node.children()
        .filter_map(|c| c.into_token())
        .map(|t| (SyntaxKind::from_raw(t.kind().0), t.text()))
        .filter(|(k, _)| is_significant(*k))
}

fn green_child(node: &GreenNodeData, kind: SyntaxKind) -> Option<&GreenNodeData> {
    node.children()
        .filter_map(|c| c.into_node())
        .find(|n| SyntaxKind::from_raw(n.kind().0) == kind)
}

/// First direct node or token whose kind is `want`.
fn find(node: &SyntaxNode, want: impl Fn(SyntaxKind) -> bool) -> Option<SyntaxElement> {
    let mut start = node.text_range().start();
    for c in node.green().children() {
        let len = c.text_len();
        if want(SyntaxKind::from_raw(c.kind().0)) {
            if len == 0.into() {
                return node.children_with_tokens().find(|e| want(e.kind()));
            }
            return node.child_or_token_at_range(TextRange::at(start, len));
        }
        start += len;
    }
    None
}

/// Child nodes of `kind`.
pub fn children(node: &SyntaxNode, kind: SyntaxKind) -> impl Iterator<Item = SyntaxNode> {
    node.children().filter(move |c| c.kind() == kind)
}

/// First child node of `kind`.
pub fn child(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxNode> {
    find(node, |k| k == kind)?.into_node()
}

/// Direct tokens that are not trivia.
pub fn tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
    node.children_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| is_significant(t.kind()))
}

/// First direct token of `kind`.
pub fn token(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxToken> {
    find(node, |k| k == kind)?.into_token()
}

/// Whether the node has a direct token of `kind`.
pub fn has_token(node: &SyntaxNode, kind: SyntaxKind) -> bool {
    green_tokens(node.green()).any(|(k, _)| k == kind)
}

/// First direct token that is not trivia.
pub fn first_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    find(node, |k| !k.is_node() && is_significant(k))?.into_token()
}

/// Identifier text; an escaped identifier loses its backslash (LRM 5.6.1).
pub fn ident_text(tok: &SyntaxToken) -> String {
    unescaped((tok.kind(), tok.text())).to_string()
}

fn unescaped((kind, text): (SyntaxKind, &str)) -> &str {
    match kind {
        SyntaxKind::EscapedIdent => text.trim_start_matches('\\'),
        _ => text,
    }
}

/// Text of a `Name` node. Array methods such as `and` are named by a
/// keyword (LRM 7.12.3).
pub fn name_text(name: &SyntaxNode) -> Option<String> {
    green_name(name.green()).map(str::to_string)
}

fn green_name(name: &GreenNodeData) -> Option<&str> {
    green_tokens(name)
        .find(|(k, _)| is_ident(*k) || k.is_keyword())
        .map(unescaped)
}

fn is_ident(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::Ident | SyntaxKind::EscapedIdent)
}

/// Name declared by a node with a `Name` child.
pub fn name_of(node: &SyntaxNode) -> Option<String> {
    let name = green_child(node.green(), SyntaxKind::Name)?;
    green_name(name).map(str::to_string)
}

/// Identifier tokens of a direct name or `ScopedName` child, as segments:
/// `a` gives `["a"]`, `p::a` gives `["p", "a"]`.
pub fn path_segments(node: &SyntaxNode) -> Vec<String> {
    segments(node).map(str::to_string).collect()
}

/// [`path_segments`] without copying the text.
pub fn segments(node: &SyntaxNode) -> impl Iterator<Item = &str> {
    let node = node.green();
    green_tokens(green_child(node, SyntaxKind::ScopedName).unwrap_or(node))
        .filter(|(k, _)| is_ident(*k))
        .map(unescaped)
}

/// Whether a node kind is an expression.
pub fn is_expr(kind: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        kind,
        NameExpr
            | MemberExpr
            | SelectExpr
            | CallExpr
            | SystemCallExpr
            | LiteralExpr
            | ParenExpr
            | UnaryExpr
            | BinaryExpr
            | ConditionalExpr
            | InsideExpr
            | RangeExpr
            | ConcatExpr
            | ReplicationExpr
            | StreamingExpr
            | AssignPatternExpr
            | CastExpr
            | TypeRefExpr
            | TaggedExpr
            | MatchesExpr
            | NewExpr
            | IncDecExpr
            | AssignExpr
            | MinTypMaxExpr
            | Error
    )
}

/// Child expression nodes, in order.
pub fn exprs(node: &SyntaxNode) -> Vec<SyntaxNode> {
    node.children().filter(|c| is_expr(c.kind())).collect()
}

/// The operator token of a unary or binary expression.
pub fn operator(node: &SyntaxNode) -> Option<SyntaxKind> {
    green_tokens(node.green()).map(|(k, _)| k).next()
}

/// Significant text of a node with single spaces, as in diagnostics.
pub fn text(node: &SyntaxNode) -> String {
    verilox_syntax::node_text(node)
}
