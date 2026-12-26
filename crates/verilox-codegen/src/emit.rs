// SPDX-License-Identifier: Apache-2.0
use std::collections::{HashMap, HashSet};

use verilox_hir::internal as ast;
use verilox_span::internal::on_large_stack;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::printer::{layout, Printer, Tok};

/// Normalized source for one file: comments and layout replaced, minimal
/// parentheses, literals and names as written, non-ANSI module headers
/// rewritten as ANSI headers.
pub fn emit(root: &SyntaxNode) -> String {
    let green = root.green().to_owned();
    on_large_stack(|| file(&SyntaxNode::new_root(green.clone())))
}

fn file(root: &SyntaxNode) -> String {
    let mut p = Printer::new(None);
    for item in root.children() {
        match item.kind() {
            SyntaxKind::ModuleDecl | SyntaxKind::InterfaceDecl => module(&mut p, &item),
            _ => p.node(&item),
        }
    }
    layout(&p.toks)
}

fn is_direction(k: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(k, KwInput | KwOutput | KwInout | KwRef)
}

/// Tokens of a declaration before its declarators: the keywords `keep`
/// accepts, and the data type when `types` is set.
fn decl_head(decl: &SyntaxNode, keep: &dyn Fn(SyntaxKind) -> bool, types: bool) -> Vec<Tok> {
    let mut p = Printer::new(None);
    for el in decl.children_with_tokens() {
        match el {
            rowan::NodeOrToken::Token(t) => {
                let k = t.kind();
                if !k.is_trivia() && keep(k) && !matches!(k, SyntaxKind::Semi | SyntaxKind::Comma) {
                    p.push(t.text(), k, decl.kind());
                }
            }
            rowan::NodeOrToken::Node(c) => {
                if types && !matches!(c.kind(), SyntaxKind::Declarator) {
                    p.node(&c);
                }
            }
        }
    }
    p.toks
}

fn dims(d: &SyntaxNode) -> Vec<Tok> {
    let mut p = Printer::new(None);
    for u in ast::children(d, SyntaxKind::UnpackedDim) {
        p.node(&u);
    }
    p.toks
}

fn module(p: &mut Printer, m: &SyntaxNode) {
    let Some(list) = ast::child(m, SyntaxKind::NonAnsiPortList) else {
        p.node(m);
        return;
    };
    let order: Vec<String> = ast::children(&list, SyntaxKind::NonAnsiPort)
        .filter_map(|n| {
            ast::name_of(&n).or_else(|| {
                ast::exprs(&n)
                    .first()
                    .and_then(|e| ast::path_segments(e).pop())
            })
        })
        .collect();
    let ports: HashSet<&str> = order.iter().map(String::as_str).collect();
    let mut dir: HashMap<String, Vec<Tok>> = HashMap::new();
    let mut ty: HashMap<String, Vec<Tok>> = HashMap::new();
    let mut unpacked: HashMap<String, Vec<Tok>> = HashMap::new();
    for pd in ast::children(m, SyntaxKind::PortDecl) {
        let d = decl_head(&pd, &is_direction, false);
        let t = decl_head(&pd, &|k| !is_direction(k), true);
        for decl in ast::children(&pd, SyntaxKind::Declarator) {
            if let Some(n) = ast::name_of(&decl) {
                dir.insert(n.clone(), d.clone());
                ty.insert(n.clone(), t.clone());
                unpacked.insert(n, dims(&decl));
            }
        }
    }
    let mut merged: HashSet<String> = HashSet::new();
    for dd in m
        .children()
        .filter(|c| matches!(c.kind(), SyntaxKind::DataDecl | SyntaxKind::NetDecl))
    {
        let head = decl_head(&dd, &|_| true, true);
        for decl in ast::children(&dd, SyntaxKind::Declarator) {
            let Some(n) = ast::name_of(&decl) else {
                continue;
            };
            if ports.contains(n.as_str()) && ast::exprs(&decl).is_empty() {
                ty.insert(n.clone(), head.clone());
                merged.insert(n);
            }
        }
    }
    for el in m.children_with_tokens() {
        match el {
            rowan::NodeOrToken::Token(t) => {
                let k = t.kind();
                if !k.is_trivia() {
                    p.push(t.text(), k, SyntaxKind::ModuleDecl);
                }
            }
            rowan::NodeOrToken::Node(c) => match c.kind() {
                SyntaxKind::NonAnsiPortList => {
                    p.push("(", SyntaxKind::LParen, SyntaxKind::PortList);
                    for (i, n) in order.iter().enumerate() {
                        if i > 0 {
                            p.push(",", SyntaxKind::Comma, SyntaxKind::PortList);
                        }
                        p.toks.extend(dir.get(n).cloned().unwrap_or_default());
                        p.toks.extend(ty.get(n).cloned().unwrap_or_default());
                        let kind = if n
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
                        {
                            SyntaxKind::Ident
                        } else {
                            SyntaxKind::EscapedIdent
                        };
                        let text = if kind == SyntaxKind::EscapedIdent {
                            format!("\\{n}")
                        } else {
                            n.clone()
                        };
                        p.push(text, kind, SyntaxKind::AnsiPort);
                        p.toks.extend(unpacked.get(n).cloned().unwrap_or_default());
                    }
                    p.push(")", SyntaxKind::RParen, SyntaxKind::PortList);
                }
                SyntaxKind::PortDecl => {}
                SyntaxKind::DataDecl | SyntaxKind::NetDecl => {
                    let keep: Vec<SyntaxNode> = ast::children(&c, SyntaxKind::Declarator)
                        .filter(|d| ast::name_of(d).is_none_or(|n| !merged.contains(&n)))
                        .collect();
                    if keep.is_empty() {
                        continue;
                    }
                    p.toks.extend(decl_head(&c, &|_| true, true));
                    for (i, d) in keep.iter().enumerate() {
                        if i > 0 {
                            p.push(",", SyntaxKind::Comma, c.kind());
                        }
                        p.node(d);
                    }
                    p.push(";", SyntaxKind::Semi, c.kind());
                }
                _ => p.node(&c),
            },
        }
    }
}
