// SPDX-License-Identifier: Apache-2.0
//! Typed access to syntax nodes.

use verilox_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

/// Child nodes of `kind`.
pub fn children(node: &SyntaxNode, kind: SyntaxKind) -> impl Iterator<Item = SyntaxNode> {
    node.children().filter(move |c| c.kind() == kind)
}

/// First child node of `kind`.
pub fn child(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxNode> {
    children(node, kind).next()
}

/// Direct tokens that are not trivia.
pub fn tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> {
    node.children_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia() && t.kind() != SyntaxKind::Unknown)
}

/// First direct token of `kind`.
pub fn token(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxToken> {
    tokens(node).find(|t| t.kind() == kind)
}

/// Whether the node has a direct token of `kind`.
pub fn has_token(node: &SyntaxNode, kind: SyntaxKind) -> bool {
    token(node, kind).is_some()
}

/// First direct token that is not trivia.
pub fn first_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    tokens(node).next()
}

/// Identifier text; an escaped identifier loses its backslash (LRM 5.6.1).
pub fn ident_text(tok: &SyntaxToken) -> String {
    match tok.kind() {
        SyntaxKind::EscapedIdent => tok.text().trim_start_matches('\\').to_string(),
        _ => tok.text().to_string(),
    }
}

/// Text of a `Name` node. Array methods such as `and` are named by a
/// keyword (LRM 7.12.3).
pub fn name_text(name: &SyntaxNode) -> Option<String> {
    tokens(name)
        .find(|t| {
            matches!(t.kind(), SyntaxKind::Ident | SyntaxKind::EscapedIdent)
                || t.kind().is_keyword()
        })
        .map(|t| ident_text(&t))
}

/// Name declared by a node with a `Name` child.
pub fn name_of(node: &SyntaxNode) -> Option<String> {
    child(node, SyntaxKind::Name).and_then(|n| name_text(&n))
}

/// Identifier tokens of a direct name or `ScopedName` child, as segments:
/// `a` gives `["a"]`, `p::a` gives `["p", "a"]`.
pub fn path_segments(node: &SyntaxNode) -> Vec<String> {
    if let Some(scoped) = child(node, SyntaxKind::ScopedName) {
        return idents(&scoped);
    }
    idents(node)
}

fn idents(node: &SyntaxNode) -> Vec<String> {
    tokens(node)
        .filter(|t| matches!(t.kind(), SyntaxKind::Ident | SyntaxKind::EscapedIdent))
        .map(|t| ident_text(&t))
        .collect()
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
    tokens(node).map(|t| t.kind()).next()
}

/// Significant text of a node with single spaces, as in diagnostics.
pub fn text(node: &SyntaxNode) -> String {
    verilox_syntax::node_text(node)
}
