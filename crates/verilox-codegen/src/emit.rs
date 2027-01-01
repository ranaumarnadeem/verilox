// SPDX-License-Identifier: Apache-2.0
use std::collections::{HashMap, HashSet};

use verilox_hir::internal as ast;
use verilox_span::internal::on_large_stack;
use verilox_syntax::internal::below;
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
    let mut out = String::new();
    let mut p = Printer::new(None);
    let mut directives = directives(root).into_iter().peekable();
    let mut drive = "`nounconnected_drive".to_string();
    let mut scale = String::new();
    for item in root.children() {
        let start = item.text_range().start().into();
        let (mut now, mut unit) = (drive.clone(), scale.clone());
        while let Some((_, text)) = directives.next_if(|(at, _)| *at < start) {
            match text.starts_with("`timescale") {
                true => unit = text,
                false => now = text,
            }
        }
        for (now, last) in [(now, &mut drive), (unit, &mut scale)] {
            if now != *last {
                out.push_str(&layout(&std::mem::take(&mut p.toks)));
                out.push_str(&format!("{now}\n"));
                *last = now;
            }
        }
        match item.kind() {
            SyntaxKind::ModuleDecl | SyntaxKind::InterfaceDecl => module(&mut p, &item),
            _ => p.node(&item),
        }
    }
    out.push_str(&layout(&p.toks));
    out
}

/// The directives that change the value of open inputs or the time unit, each
/// with its place.
fn directives(root: &SyntaxNode) -> Vec<(u32, String)> {
    let mut next = 0;
    let tokens = below(root.green()).filter_map(|e| e.into_token());
    let mut tokens = tokens
        .map(|t| {
            let start = next;
            next += u32::from(t.text_len());
            (start, t)
        })
        .filter(|(_, t)| SyntaxKind::from_raw(t.kind().0) == SyntaxKind::DirectiveTrivia)
        .filter(|(_, t)| !t.text().trim().is_empty());
    let mut out = Vec::new();
    while let Some((start, t)) = tokens.next() {
        let now = match t.text() {
            "`unconnected_drive" => match tokens.next().map(|(_, t)| t.text()) {
                Some(pull @ ("pull0" | "pull1")) => format!("`unconnected_drive {pull}"),
                _ => continue,
            },
            "`nounconnected_drive" | "`resetall" => "`nounconnected_drive".to_string(),
            "`timescale" => {
                // `1ns/1ps` or `1 ns / 1 ps`.
                let is_unit = |w: &String| w.ends_with('s');
                let mut words = Vec::new();
                while words.iter().filter(|w| is_unit(w)).count() < 2 {
                    match tokens.next().map(|(_, t)| t.text()) {
                        Some(w) if !w.starts_with('`') => words.push(w.to_string()),
                        _ => break,
                    }
                }
                let text = words.concat();
                match text.split_once('/') {
                    Some((unit, precision)) => format!("`timescale {unit} / {precision}"),
                    None => continue,
                }
            }
            _ => continue,
        };
        out.push((start, now));
    }
    out
}

/// Whether the header of `m` can hold the declarations of its ports: each is
/// a name, and they need no constant that the body declares.
fn fits_header(m: &SyntaxNode, list: &SyntaxNode) -> bool {
    let mut ports = ast::listed_ports(list).into_iter();
    let body: HashSet<String> = ast::children(m, SyntaxKind::ParamDecl)
        .flat_map(|d| ast::children(&d, SyntaxKind::ParamAssign).collect::<Vec<_>>())
        .filter_map(|a| ast::name_of(&a))
        .collect();
    let mut used = ast::children(m, SyntaxKind::PortDecl)
        .flat_map(|d| d.descendants().collect::<Vec<_>>())
        .filter(|n| n.kind() == SyntaxKind::NameExpr)
        .flat_map(|n| ast::path_segments(&n));
    ports.all(|(_, inner, p)| ast::has_expr(&p) && inner.is_none())
        && !used.any(|n| body.contains(&n))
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

fn attributes(node: &SyntaxNode) -> Vec<Tok> {
    let mut p = Printer::new(None);
    for a in ast::attributes(node) {
        p.node(&a);
    }
    p.toks
}

fn module(p: &mut Printer, m: &SyntaxNode) {
    let list = ast::child(m, SyntaxKind::NonAnsiPortList);
    let Some(list) = list.filter(|l| fits_header(m, l)) else {
        p.node(m);
        return;
    };
    let ports = ast::listed_ports(&list).into_iter();
    let order: Vec<String> = ports.map(|(name, ..)| name).collect();
    let ports: HashSet<&str> = order.iter().map(String::as_str).collect();
    let mut dir: HashMap<String, Vec<Tok>> = HashMap::new();
    let mut ty: HashMap<String, Vec<Tok>> = HashMap::new();
    let mut unpacked: HashMap<String, Vec<Tok>> = HashMap::new();
    let mut marks: HashMap<String, Vec<Tok>> = HashMap::new();
    for pd in ast::children(m, SyntaxKind::PortDecl) {
        let d = decl_head(&pd, &is_direction, false);
        let t = decl_head(&pd, &|k| !is_direction(k), true);
        for decl in ast::children(&pd, SyntaxKind::Declarator) {
            if let Some(n) = ast::name_of(&decl) {
                dir.insert(n.clone(), d.clone());
                marks.insert(n.clone(), attributes(&pd));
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
            if ports.contains(n.as_str()) && !ast::has_expr(&decl) {
                ty.insert(n.clone(), head.clone());
                marks.entry(n.clone()).or_default().extend(attributes(&dd));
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
                        p.toks.extend(marks.get(n).cloned().unwrap_or_default());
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
                // Printed with what they belong to.
                SyntaxKind::PortDecl | SyntaxKind::Attribute => {}
                SyntaxKind::DataDecl | SyntaxKind::NetDecl => {
                    let keep: Vec<SyntaxNode> = ast::children(&c, SyntaxKind::Declarator)
                        .filter(|d| ast::name_of(d).is_none_or(|n| !merged.contains(&n)))
                        .collect();
                    if keep.is_empty() {
                        continue;
                    }
                    p.toks.extend(attributes(&c));
                    p.toks.extend(decl_head(&c, &|_| true, true));
                    for (i, d) in keep.iter().enumerate() {
                        if i > 0 {
                            p.push(",", SyntaxKind::Comma, c.kind());
                        }
                        p.node(d);
                    }
                    p.push(";", SyntaxKind::Semi, c.kind());
                }
                _ => {
                    p.toks.extend(attributes(&c));
                    p.node(&c);
                }
            },
        }
    }
}
