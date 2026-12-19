// SPDX-License-Identifier: Apache-2.0
use std::path::PathBuf;

use verilox_const::{parse_literal, Base, Bit, LogicVec};
use verilox_diag::Code;
use verilox_hir::internal as ast;
use verilox_span::Span;
use verilox_syntax::{SyntaxKind, SyntaxNode};

use crate::elab::Elab;
use crate::ir::{Expr, ExprKind, Stmt};
use crate::scope::Env;
use crate::ty::Value;

/// The text of a string value, packed or not.
fn text_of(v: Value) -> Option<String> {
    match v {
        Value::Str(s) => Some(s),
        Value::Logic(l) => {
            let bytes: Vec<u8> = (0..l.width() / 8)
                .rev()
                .map(|k| {
                    (0..8).fold(0u8, |b, i| {
                        b | (u8::from(l.get(k * 8 + i) == Bit::One) << i)
                    })
                })
                .skip_while(|&b| b == 0)
                .collect();
            String::from_utf8(bytes).ok()
        }
        _ => None,
    }
}

/// An address or a word of a memory file (LRM 21.4.3).
enum Token<'t> {
    Address(&'t str),
    Word(&'t str),
}

fn tokens(text: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("//") {
            rest = r.find('\n').map_or("", |k| &r[k..]);
            continue;
        }
        if let Some(r) = rest.strip_prefix("/*") {
            rest = r.find("*/").map_or("", |k| &r[k + 2..]);
            continue;
        }
        let comment = |k: usize| rest[k..].starts_with("//") || rest[k..].starts_with("/*");
        let end = rest
            .char_indices()
            .find(|&(k, c)| c.is_whitespace() || (k > 0 && comment(k)))
            .map_or(rest.len(), |(k, _)| k);
        if end == 0 {
            return out;
        }
        let word = &rest[..end];
        out.push(match word.strip_prefix('@') {
            Some(a) => Token::Address(a),
            None => Token::Word(word),
        });
        rest = &rest[end..];
    }
}

impl Elab<'_> {
    /// `$readmemh` or `$readmemb` with a constant file name, into a whole
    /// unpacked array: an assignment of the contents, x where the file gives
    /// none. Relative names are found in the folder of the file the call is
    /// in.
    pub(crate) fn lower_readmem(&mut self, env: &Env, x: &SyntaxNode, span: Span) -> Option<Stmt> {
        let name = ast::first_token(x)?.text().to_string();
        let base = match name.as_str() {
            "$readmemh" => Base::Hex,
            "$readmemb" => Base::Binary,
            _ => return None,
        };
        let list = ast::child(x, SyntaxKind::ArgList)?;
        let args: Vec<SyntaxNode> = list.children().flat_map(|a| ast::exprs(&a)).collect();
        let (file, mem) = (args.first()?, args.get(1)?);
        let file = text_of(self.try_const(env, file)?)?;
        let ty = self.expr_ty(env, mem)?;
        let [(left, right)] = ty.unpacked.as_slice() else {
            return None;
        };
        let (left, right) = (*left, *right);
        let width = ty.width();
        let (low, high) = (left.min(right), left.max(right));
        let mut at = |k: usize, dflt: i64| match args.get(k) {
            Some(e) => self.try_const(env, e).and_then(|v| v.as_i64()),
            None => Some(dflt),
        };
        let (start, finish) = (at(2, low)?, at(3, high)?);
        let mut path = PathBuf::from(&file);
        if path.is_relative() {
            if let Some(dir) = self.opts.files.get(&span.file).and_then(|p| p.parent()) {
                path = dir.join(path);
            }
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => {
                let msg = format!("cannot read memory file '{file}'");
                self.diag(Code::ReadMem, Some(span), msg);
                return None;
            }
        };
        let size = u32::try_from(high - low + 1).ok()?;
        let total = width.checked_mul(size)?;
        let mut contents = LogicVec::from_bits(&vec![Bit::X; total as usize]);
        let step = if finish < start { -1 } else { 1 };
        let mut address = start;
        for token in tokens(&text) {
            let word = match token {
                Token::Address(a) => {
                    let parsed = i64::from_str_radix(&a.replace('_', ""), 16);
                    let outside = |n: i64| (n - start) * step < 0 || (finish - n) * step < 0;
                    match parsed {
                        Ok(n) if !outside(n) && (low..=high).contains(&n) => address = n,
                        _ => {
                            let msg = format!(
                                "invalid or out of range address '@{a}' in memory file '{file}'"
                            );
                            self.diag(Code::ReadMem, Some(span), msg);
                            return None;
                        }
                    }
                    continue;
                }
                Token::Word(w) => w,
            };
            let outside = (address - start) * step < 0 || (finish - address) * step < 0;
            if outside || address < low || address > high {
                break;
            }
            let Ok(value) = parse_literal(Some(width), false, base, word) else {
                let msg = format!("invalid word '{word}' in memory file '{file}'");
                self.diag(Code::ReadMem, Some(span), msg);
                return None;
            };
            // LRM 7.4.5: the leftmost element is in the highest bits.
            let place = u32::try_from((address - left).abs()).ok()?;
            let lsb = (size - 1 - place) * width;
            for i in 0..width {
                contents.set(lsb + i, value.value.get(i));
            }
            address += step;
        }
        let lhs = self.lower_lhs(env, mem, span);
        let rhs = Expr {
            kind: ExprKind::Const(contents),
            width: total,
            signed: false,
            span,
        };
        Some(Stmt::Assign {
            lhs,
            rhs,
            blocking: true,
            span,
        })
    }
}
