// SPDX-License-Identifier: Apache-2.0
//! Typed access to syntax nodes.

use std::collections::HashSet;

use verilox_syntax::internal::{below, GreenNodeData, TextRange};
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

/// Direct node or token number `n` of those whose kind is `want`.
fn find_nth(
    node: &SyntaxNode,
    n: usize,
    want: impl Fn(SyntaxKind) -> bool,
) -> Option<SyntaxElement> {
    let mut start = node.text_range().start();
    let mut skipped = n;
    for c in node.green().children() {
        let len = c.text_len();
        if want(SyntaxKind::from_raw(c.kind().0)) {
            if skipped == 0 {
                // Children without text share their offset with others.
                if len == 0.into() {
                    return node
                        .children_with_tokens()
                        .filter(|e| want(e.kind()))
                        .nth(n);
                }
                return node.child_or_token_at_range(TextRange::at(start, len));
            }
            skipped -= 1;
        }
        start += len;
    }
    None
}

/// First direct node or token whose kind is `want`.
fn find(node: &SyntaxNode, want: impl Fn(SyntaxKind) -> bool) -> Option<SyntaxElement> {
    find_nth(node, 0, want)
}

/// Child nodes of `kind`.
pub fn children(node: &SyntaxNode, kind: SyntaxKind) -> impl Iterator<Item = SyntaxNode> {
    node.children().filter(move |c| c.kind() == kind)
}

/// First child node of `kind`.
pub fn child(node: &SyntaxNode, kind: SyntaxKind) -> Option<SyntaxNode> {
    find(node, |k| k == kind)?.into_node()
}

/// The attribute instances written before `node` (LRM 5.12).
pub fn attributes(node: &SyntaxNode) -> Vec<SyntaxNode> {
    let before = std::iter::successors(node.prev_sibling(), |n| n.prev_sibling());
    let mut found: Vec<SyntaxNode> = before
        .take_while(|n| n.kind() == SyntaxKind::Attribute)
        .collect();
    found.reverse();
    found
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
    token_kinds(node).any(|k| k == kind)
}

/// Kinds of the direct tokens that are not trivia.
pub fn token_kinds(node: &SyntaxNode) -> impl Iterator<Item = SyntaxKind> + '_ {
    green_tokens(node.green()).map(|(k, _)| k)
}

/// Text of the first direct token that is not trivia.
pub fn first_text(node: &SyntaxNode) -> Option<&str> {
    green_tokens(node.green()).map(|(_, text)| text).next()
}

/// First direct token that is not trivia.
pub fn first_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    find(node, |k| !k.is_node() && is_significant(k))?.into_token()
}

/// Identifier text; an escaped identifier loses its backslash (LRM 5.6.1).
pub fn ident_text(tok: &SyntaxToken) -> String {
    unescaped((tok.kind(), tok.text())).to_string()
}

pub(crate) fn unescaped((kind, text): (SyntaxKind, &str)) -> &str {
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

/// The name of a port in a header without declarations, and the expression
/// inside the module that it stands for unless that is a signal of the same
/// name (LRM 23.2.2.1). A port without a name, or with the name of one before
/// it, gets one from its position.
pub fn listed_port(port: &SyntaxNode) -> (String, Option<SyntaxNode>) {
    let before = std::iter::successors(port.prev_sibling(), |p| p.prev_sibling());
    let before = before.filter(|p| p.kind() == SyntaxKind::NonAnsiPort);
    let before: Vec<Option<String>> = before.map(|p| written_name(&p)).collect();
    let name = written_name(port).filter(|n| !before.iter().flatten().any(|b| b == n));
    at_position(port, name, before.len())
}

/// [`listed_port`] of every port in a header, with the port.
pub fn listed_ports(list: &SyntaxNode) -> Vec<(String, Option<SyntaxNode>, SyntaxNode)> {
    let mut seen = HashSet::new();
    let ports = children(list, SyntaxKind::NonAnsiPort).enumerate();
    let ports = ports.map(|(k, port)| {
        let name = written_name(&port).filter(|n| seen.insert(n.clone()));
        let (name, inner) = at_position(&port, name, k);
        (name, inner, port)
    });
    ports.collect()
}

fn at_position(port: &SyntaxNode, name: Option<String>, k: usize) -> (String, Option<SyntaxNode>) {
    let whole = plain_name(port).is_some_and(|n| name.as_ref() == Some(&n));
    let inner = first_expr(port).filter(|_| !whole);
    (name.unwrap_or_else(|| format!("port${}", k + 1)), inner)
}

fn written_name(port: &SyntaxNode) -> Option<String> {
    name_of(port).or_else(|| plain_name(port))
}

/// The name that is the whole expression of a port.
fn plain_name(port: &SyntaxNode) -> Option<String> {
    let inner = first_expr(port).filter(|e| e.kind() == SyntaxKind::NameExpr)?;
    let mut path = path_segments(&inner);
    path.pop().filter(|_| path.is_empty())
}

/// Identifier tokens of a direct name or `ScopedName` child, as segments:
/// `a` gives `["a"]`, `p::a` gives `["p", "a"]`.
pub fn path_segments(node: &SyntaxNode) -> Vec<String> {
    segments(node).map(str::to_string).collect()
}

/// [`path_segments`] without copying the text.
pub fn segments(node: &SyntaxNode) -> impl Iterator<Item = &str> {
    green_segments(node.green())
}

fn green_segments(node: &GreenNodeData) -> impl Iterator<Item = &str> {
    green_tokens(green_child(node, SyntaxKind::ScopedName).unwrap_or(node))
        .filter(|(k, _)| is_ident(*k) || *k == SyntaxKind::SystemIdent)
        .map(unescaped)
}

/// Name of the module, interface or primitive of an `Instantiation`.
pub fn instantiated(node: &GreenNodeData) -> Option<&str> {
    green_segments(green_child(node, SyntaxKind::TypeName)?).last()
}

/// Whether a node or token of a kind that is `want` is at or below `node`.
pub fn contains(node: &SyntaxNode, want: impl Fn(SyntaxKind) -> bool) -> bool {
    want(node.kind()) || below(node.green()).any(|e| want(SyntaxKind::from_raw(e.kind().0)))
}

/// Green nodes of `kind` below `node`, in source order.
pub fn green_nodes(
    node: &SyntaxNode,
    kind: SyntaxKind,
) -> impl Iterator<Item = &GreenNodeData> + '_ {
    below(node.green())
        .filter_map(|e| e.into_node())
        .filter(move |n| SyntaxKind::from_raw(n.kind().0) == kind)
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
pub fn exprs(node: &SyntaxNode) -> impl Iterator<Item = SyntaxNode> {
    node.children().filter(|c| is_expr(c.kind()))
}

/// The first `N` child expression nodes.
pub fn operands<const N: usize>(node: &SyntaxNode) -> [Option<SyntaxNode>; N] {
    let mut exprs = exprs(node);
    std::array::from_fn(|_| exprs.next())
}

/// Child expression node number `n`, from 0.
pub fn nth_expr(node: &SyntaxNode, n: usize) -> Option<SyntaxNode> {
    find_nth(node, n, is_expr)?.into_node()
}

/// First child expression node.
pub fn first_expr(node: &SyntaxNode) -> Option<SyntaxNode> {
    nth_expr(node, 0)
}

/// Last child expression node.
pub fn last_expr(node: &SyntaxNode) -> Option<SyntaxNode> {
    nth_expr(node, green_exprs(node).count().checked_sub(1)?)
}

/// Whether the node has a child expression node.
pub fn has_expr(node: &SyntaxNode) -> bool {
    green_exprs(node).next().is_some()
}

fn green_exprs(node: &SyntaxNode) -> impl Iterator<Item = SyntaxKind> + '_ {
    let kinds = node.green().children();
    kinds
        .map(|c| SyntaxKind::from_raw(c.kind().0))
        .filter(|k| is_expr(*k))
}

/// The type of the variable that an entry of a `for` header declares: its
/// own, or that of the entry before it (LRM 12.7.1). `None` for an assignment
/// to a variable declared outside the loop.
pub fn for_init_type(init: &SyntaxNode) -> Option<SyntaxNode> {
    green_child(init.green(), SyntaxKind::Name)?;
    std::iter::successors(Some(init.clone()), |i| i.prev_sibling())
        .filter(|i| i.kind() == SyntaxKind::ForInit)
        .find_map(|i| child(&i, SyntaxKind::DataType))
}

/// The variable that an entry of a `for` header declares or assigns.
pub fn for_init_name(init: &SyntaxNode) -> Option<String> {
    name_of(init).or_else(|| path_segments(&first_expr(init)?).pop())
}

/// Whether `node` is the key of a `key: value` assignment pattern item, which
/// can be the name of a member.
pub fn is_pattern_key(node: &SyntaxNode) -> bool {
    node.parent().is_some_and(|p| {
        p.kind() == SyntaxKind::PatternItem && p.last_child().as_ref() != Some(node)
    })
}

/// The operator token of a unary or binary expression.
pub fn operator(node: &SyntaxNode) -> Option<SyntaxKind> {
    token_kinds(node).next()
}

/// Significant text of a node with single spaces, as in diagnostics.
pub fn text(node: &SyntaxNode) -> String {
    verilox_syntax::node_text(node)
}

#[cfg(test)]
mod tests {
    use verilox_span::SourceDb;
    use verilox_syntax::{parse, preprocess, Options, ParseOptions};

    use super::*;

    #[test]
    fn single_operands_equal_those_of_exprs() {
        let mut db = SourceDb::new();
        let file = db.add(
            "t",
            "module m; assign y = a ? : b[3:0] + {2{c}}; assign = ; initial x = f(, 1)[]; endmodule",
        );
        let pp = preprocess(&mut db, file, &Options::default());
        let tree = parse(&db, &pp, &ParseOptions::default()).syntax();
        let mut empty = 0;
        for node in tree.descendants() {
            let all: Vec<SyntaxNode> = exprs(&node).collect();
            empty += all.iter().filter(|e| e.text_range().is_empty()).count();
            assert_eq!(has_expr(&node), !all.is_empty());
            assert_eq!(first_expr(&node).as_ref(), all.first());
            assert_eq!(last_expr(&node).as_ref(), all.last());
            assert_eq!(operands(&node), [0, 1, 2].map(|n| all.get(n).cloned()));
            for n in 0..=all.len() {
                assert_eq!(nth_expr(&node, n).as_ref(), all.get(n));
            }
        }
        assert!(empty > 0);
    }
}
