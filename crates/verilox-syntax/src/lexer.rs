// SPDX-License-Identifier: Apache-2.0
use verilox_diag::{Code, Diagnostic};
use verilox_span::{FileId, Span};

use crate::keywords::KeywordVersion;
use crate::kind::SyntaxKind;

/// A token. Its text is the text of its span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    /// Token kind.
    pub kind: SyntaxKind,
    /// Location of the token's text.
    pub span: Span,
}

const DIRECTIVES: &[&str] = &[
    "begin_keywords",
    "celldefine",
    "default_decay_time",
    "default_nettype",
    "default_trireg_strength",
    "define",
    "delay_mode_distributed",
    "delay_mode_path",
    "delay_mode_unit",
    "delay_mode_zero",
    "else",
    "elsif",
    "end_keywords",
    "endcelldefine",
    "endif",
    "ifdef",
    "ifndef",
    "include",
    "line",
    "nounconnected_drive",
    "pragma",
    "resetall",
    "timescale",
    "unconnected_drive",
    "undef",
    "undefineall",
    "__FILE__",
    "__LINE__",
];

/// Whether `` `name`` is a compiler directive or a predefined macro rather
/// than a user macro.
pub fn is_directive_name(name: &str) -> bool {
    DIRECTIVES.contains(&name)
}

const PUNCT: &[(&[u8], SyntaxKind)] = &[
    (b"<<<=", SyntaxKind::AShlEq),
    (b">>>=", SyntaxKind::AShrEq),
    (b"===", SyntaxKind::EqEqEq),
    (b"!==", SyntaxKind::BangEqEq),
    (b"==?", SyntaxKind::EqEqQuestion),
    (b"!=?", SyntaxKind::BangEqQuestion),
    (b"<<<", SyntaxKind::AShl),
    (b">>>", SyntaxKind::AShr),
    (b"<<=", SyntaxKind::ShlEq),
    (b">>=", SyntaxKind::ShrEq),
    (b"<->", SyntaxKind::DoubleArrow),
    (b"->>", SyntaxKind::ArrowArrow),
    (b"&&&", SyntaxKind::AmpAmpAmp),
    (b"|->", SyntaxKind::PipeArrow),
    (b"|=>", SyntaxKind::PipeDoubleArrow),
    (b"#-#", SyntaxKind::HashMinusHash),
    (b"#=#", SyntaxKind::HashEqHash),
    (b"==", SyntaxKind::EqEq),
    (b"!=", SyntaxKind::BangEq),
    (b"<=", SyntaxKind::Le),
    (b">=", SyntaxKind::Ge),
    (b"<<", SyntaxKind::Shl),
    (b">>", SyntaxKind::Shr),
    (b"&&", SyntaxKind::AmpAmp),
    (b"||", SyntaxKind::PipePipe),
    (b"->", SyntaxKind::Arrow),
    (b"++", SyntaxKind::PlusPlus),
    (b"--", SyntaxKind::MinusMinus),
    (b"**", SyntaxKind::StarStar),
    (b"+=", SyntaxKind::PlusEq),
    (b"-=", SyntaxKind::MinusEq),
    (b"*=", SyntaxKind::StarEq),
    (b"%=", SyntaxKind::PercentEq),
    (b"&=", SyntaxKind::AmpEq),
    (b"|=", SyntaxKind::PipeEq),
    (b"^=", SyntaxKind::CaretEq),
    (b"~&", SyntaxKind::TildeAmp),
    (b"~|", SyntaxKind::TildePipe),
    (b"~^", SyntaxKind::TildeCaret),
    (b"^~", SyntaxKind::CaretTilde),
    (b"+:", SyntaxKind::PlusColon),
    (b"-:", SyntaxKind::MinusColon),
    (b"::", SyntaxKind::ColonColon),
    (b":=", SyntaxKind::ColonEq),
    (b"##", SyntaxKind::HashHash),
    (b"@@", SyntaxKind::AtAt),
    (b".*", SyntaxKind::DotStar),
    (b")", SyntaxKind::RParen),
    (b"[", SyntaxKind::LBracket),
    (b"]", SyntaxKind::RBracket),
    (b"{", SyntaxKind::LBrace),
    (b"}", SyntaxKind::RBrace),
    (b";", SyntaxKind::Semi),
    (b",", SyntaxKind::Comma),
    (b".", SyntaxKind::Dot),
    (b":", SyntaxKind::Colon),
    (b"#", SyntaxKind::Hash),
    (b"@", SyntaxKind::At),
    (b"?", SyntaxKind::Question),
    (b"+", SyntaxKind::Plus),
    (b"-", SyntaxKind::Minus),
    (b"*", SyntaxKind::Star),
    (b"%", SyntaxKind::Percent),
    (b"=", SyntaxKind::Eq),
    (b"<", SyntaxKind::Lt),
    (b">", SyntaxKind::Gt),
    (b"!", SyntaxKind::Bang),
    (b"&", SyntaxKind::Amp),
    (b"|", SyntaxKind::Pipe),
    (b"^", SyntaxKind::Caret),
    (b"~", SyntaxKind::Tilde),
];

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn is_based_digit(b: u8) -> bool {
    b.is_ascii_hexdigit() || matches!(b, b'x' | b'X' | b'z' | b'Z' | b'?' | b'_')
}

/// Lexer state for one file. The file text is passed to every call, so the
/// source database may change between calls.
#[derive(Clone, Debug)]
pub struct Lexer {
    file: FileId,
    pos: usize,
    end: usize,
    base: Option<u8>,
    zero_size: Option<Span>,
    diagnostics: Vec<Diagnostic>,
}

impl Lexer {
    /// A lexer over bytes `start..end` of `file`.
    pub fn new(file: FileId, start: usize, end: usize) -> Lexer {
        Lexer {
            file,
            pos: start,
            end,
            base: None,
            zero_size: None,
            diagnostics: Vec::new(),
        }
    }

    /// The file being lexed.
    pub fn file(&self) -> FileId {
        self.file
    }

    /// Byte offset of the next token.
    pub fn position(&self) -> usize {
        self.pos
    }

    /// Diagnostics produced since the last call.
    pub fn take_diagnostics(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.diagnostics)
    }

    fn error(&mut self, code: Code, start: usize, end: usize, message: String) {
        self.diagnostics.push(Diagnostic::new(
            code,
            Span::new(self.file, start, end),
            message,
        ));
    }

    /// Lexes the next token of `text`, the full text of the lexer's file.
    /// Returns [`SyntaxKind::Eof`] at the end.
    pub fn next_token(&mut self, text: &str, version: KeywordVersion) -> Token {
        let end = self.end.min(text.len());
        let bytes = &text.as_bytes()[..end];
        let start = self.pos;
        if start >= end {
            return Token {
                kind: SyntaxKind::Eof,
                span: Span::new(self.file, end, end),
            };
        }
        let (kind, stop) = self.scan(text, bytes, start, version);
        let stop = stop.clamp(start + 1, end);
        self.pos = stop;
        if !kind.is_trivia() {
            match kind {
                SyntaxKind::IntegerBase => {}
                SyntaxKind::IntLiteral => {
                    self.base = None;
                    let digits = text.get(start..stop).unwrap_or("");
                    self.zero_size = digits
                        .bytes()
                        .all(|b| b == b'0' || b == b'_')
                        .then(|| Span::new(self.file, start, stop));
                }
                _ => {
                    self.base = None;
                    self.zero_size = None;
                }
            }
        }
        Token {
            kind,
            span: Span::new(self.file, start, stop),
        }
    }

    fn scan(
        &mut self,
        text: &str,
        bytes: &[u8],
        start: usize,
        version: KeywordVersion,
    ) -> (SyntaxKind, usize) {
        let at = |i: usize| bytes.get(i).copied();
        let c = bytes[start];
        match c {
            b' ' | b'\t' | 0x0B | 0x0C => (SyntaxKind::Whitespace, skip_ws(bytes, start)),
            b'\r' if at(start + 1) == Some(b'\n') => (SyntaxKind::Newline, start + 2),
            b'\r' => (SyntaxKind::Whitespace, skip_ws(bytes, start)),
            b'\n' => (SyntaxKind::Newline, start + 1),
            b'/' => match at(start + 1) {
                Some(b'/') => (SyntaxKind::LineComment, line_end(bytes, start)),
                Some(b'*') => self.block_comment(text, bytes, start),
                Some(b'=') => (SyntaxKind::SlashEq, start + 2),
                _ => (SyntaxKind::Slash, start + 1),
            },
            b'"' => self.string(bytes, start),
            b'`' => self.backtick(text, bytes, start),
            b'\\' => self.backslash(text, bytes, start),
            b'$' => {
                if at(start + 1).is_some_and(is_ident_char) {
                    (SyntaxKind::SystemIdent, ident_end(bytes, start + 1))
                } else {
                    (SyntaxKind::Dollar, start + 1)
                }
            }
            b'\'' => self.apostrophe(bytes, start),
            _ if self.base.is_some() && is_based_digit(c) => self.based_digits(bytes, start),
            b'0'..=b'9' => number(bytes, start),
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let stop = ident_end(bytes, start);
                let word = text.get(start..stop).unwrap_or("");
                let kind = SyntaxKind::keyword(word, version).unwrap_or(SyntaxKind::Ident);
                (kind, stop)
            }
            // `(*)` and `(* )` are a parenthesized star (`@(*)`), not an attribute.
            b'(' => {
                let after = skip_ws(bytes, start + 2);
                if at(start + 1) == Some(b'*') && bytes.get(after) != Some(&b')') {
                    (SyntaxKind::AttrOpen, start + 2)
                } else {
                    (SyntaxKind::LParen, start + 1)
                }
            }
            b'*' if at(start + 1) == Some(b')') && (start == 0 || bytes[start - 1] != b'(') => {
                (SyntaxKind::AttrClose, start + 2)
            }
            b':' if at(start + 1) == Some(b'/') && !matches!(at(start + 2), Some(b'/' | b'*')) => {
                (SyntaxKind::ColonSlash, start + 2)
            }
            _ => {
                let rest = &bytes[start..];
                match PUNCT.iter().find(|(p, _)| rest.starts_with(p)) {
                    Some((p, kind)) => (*kind, start + p.len()),
                    None => self.unexpected(text, start),
                }
            }
        }
    }

    fn unexpected(&mut self, text: &str, start: usize) -> (SyntaxKind, usize) {
        let ch = text
            .get(start..)
            .and_then(|s| s.chars().next())
            .unwrap_or('\u{FFFD}');
        let stop = start + ch.len_utf8();
        self.error(
            Code::UnexpectedChar,
            start,
            stop,
            format!(
                "unexpected character '{}' (U+{:04X})",
                ch.escape_debug(),
                ch as u32
            ),
        );
        (SyntaxKind::Unknown, stop)
    }

    fn block_comment(&mut self, text: &str, bytes: &[u8], start: usize) -> (SyntaxKind, usize) {
        let body = text.get(start + 2..bytes.len()).unwrap_or("");
        match body.find("*/") {
            Some(k) => (SyntaxKind::BlockComment, start + 2 + k + 2),
            None => {
                self.error(
                    Code::UnterminatedComment,
                    start,
                    start + 2,
                    "unterminated block comment".into(),
                );
                (SyntaxKind::BlockComment, bytes.len())
            }
        }
    }

    fn string(&mut self, bytes: &[u8], start: usize) -> (SyntaxKind, usize) {
        // LRM 5.9: a triple-quoted string may span lines.
        if bytes[start..].starts_with(b"\"\"\"") {
            let mut i = start + 3;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i..].starts_with(b"\"\"\"") {
                    return (SyntaxKind::StringLiteral, i + 3);
                } else {
                    i += 1;
                }
            }
            let end = bytes.len();
            self.error(
                Code::UnterminatedString,
                start,
                end,
                "unterminated triple-quoted string literal".into(),
            );
            return (SyntaxKind::StringLiteral, end);
        }
        let mut i = start + 1;
        loop {
            match bytes.get(i).copied() {
                None => break,
                Some(b'"') => return (SyntaxKind::StringLiteral, i + 1),
                Some(b'\\') => match bytes.get(i + 1).copied() {
                    Some(b'\r') if bytes.get(i + 2) == Some(&b'\n') => i += 3,
                    Some(_) => i += 2,
                    None => i += 1,
                },
                Some(b'\n') => break,
                Some(b'\r') if bytes.get(i + 1) == Some(&b'\n') => break,
                Some(_) => i += 1,
            }
        }
        let i = i.min(bytes.len());
        self.error(
            Code::UnterminatedString,
            start,
            i,
            "unterminated string literal".into(),
        );
        (SyntaxKind::StringLiteral, i)
    }

    fn backtick(&mut self, text: &str, bytes: &[u8], start: usize) -> (SyntaxKind, usize) {
        let at = |i: usize| bytes.get(i).copied();
        match at(start + 1) {
            Some(b'"') => (SyntaxKind::MacroQuote, start + 2),
            Some(b'`') => (SyntaxKind::MacroPaste, start + 2),
            Some(b'\\') if at(start + 2) == Some(b'`') && at(start + 3) == Some(b'"') => {
                (SyntaxKind::MacroEscapedQuote, start + 4)
            }
            Some(b) if b.is_ascii_alphabetic() || b == b'_' => {
                let stop = ident_end(bytes, start + 1);
                let name = text.get(start + 1..stop).unwrap_or("");
                let kind = if is_directive_name(name) {
                    SyntaxKind::Directive
                } else {
                    SyntaxKind::MacroUsage
                };
                (kind, stop)
            }
            _ => self.unexpected(text, start),
        }
    }

    fn backslash(&mut self, text: &str, bytes: &[u8], start: usize) -> (SyntaxKind, usize) {
        match bytes.get(start + 1).copied() {
            Some(b'\n') => (SyntaxKind::LineContinuation, start + 2),
            Some(b'\r') if bytes.get(start + 2) == Some(&b'\n') => {
                (SyntaxKind::LineContinuation, start + 3)
            }
            Some(b) if !b.is_ascii_whitespace() => {
                let mut i = start + 1;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                (SyntaxKind::EscapedIdent, i)
            }
            _ => self.unexpected(text, start),
        }
    }

    fn apostrophe(&mut self, bytes: &[u8], start: usize) -> (SyntaxKind, usize) {
        let at = |i: usize| bytes.get(i).copied();
        let is_base = |b: Option<u8>| {
            matches!(
                b,
                Some(b'b' | b'B' | b'o' | b'O' | b'd' | b'D' | b'h' | b'H')
            )
        };
        let base_len = if matches!(at(start + 1), Some(b's' | b'S')) && is_base(at(start + 2)) {
            3
        } else if is_base(at(start + 1)) {
            2
        } else {
            0
        };
        if base_len > 0 {
            let stop = start + base_len;
            self.base = at(stop - 1).map(|b| b.to_ascii_lowercase());
            if let Some(size) = self.zero_size.take() {
                self.diagnostics.push(Diagnostic::new(
                    Code::BadLiteralSize,
                    size,
                    "size of a sized literal must be greater than zero",
                ));
            }
            return (SyntaxKind::IntegerBase, stop);
        }
        match at(start + 1) {
            Some(b'{') => (SyntaxKind::ApostropheBrace, start + 2),
            Some(b'0' | b'1' | b'x' | b'X' | b'z' | b'Z')
                if !at(start + 2).is_some_and(is_ident_char) =>
            {
                (SyntaxKind::UnbasedUnsized, start + 2)
            }
            _ => (SyntaxKind::Apostrophe, start + 1),
        }
    }

    fn based_digits(&mut self, bytes: &[u8], start: usize) -> (SyntaxKind, usize) {
        let base = self.base.unwrap_or(b'h');
        let mut i = start;
        while bytes.get(i).copied().is_some_and(is_based_digit) {
            i += 1;
        }
        let digits = &bytes[start..i];
        let unknown = |b: u8| matches!(b, b'x' | b'X' | b'z' | b'Z' | b'?');
        let (name, bad) = match base {
            b'b' => (
                "binary",
                digits
                    .iter()
                    .position(|&b| !(matches!(b, b'0' | b'1' | b'_') || unknown(b))),
            ),
            b'o' => (
                "octal",
                digits
                    .iter()
                    .position(|&b| !(matches!(b, b'0'..=b'7' | b'_') || unknown(b))),
            ),
            b'd' => {
                let significant = digits.iter().filter(|&&b| b != b'_').count();
                let bad = digits.iter().position(|&b| {
                    !(b.is_ascii_digit() || b == b'_' || (unknown(b) && significant == 1))
                });
                ("decimal", bad)
            }
            _ => ("hex", None),
        };
        if let Some(k) = bad {
            let at = start + k;
            self.error(
                Code::BadDigit,
                at,
                at + 1,
                format!(
                    "digit '{}' is not valid in a {name} literal",
                    digits[k] as char
                ),
            );
        }
        (SyntaxKind::BasedDigits, i)
    }
}

fn skip_ws(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        match b {
            b' ' | b'\t' | 0x0B | 0x0C => i += 1,
            b'\r' if bytes.get(i + 1) != Some(&b'\n') => i += 1,
            _ => break,
        }
    }
    i
}

fn line_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        if b == b'\n' || (b == b'\r' && bytes.get(i + 1) == Some(&b'\n')) {
            break;
        }
        i += 1;
    }
    i
}

fn ident_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while bytes.get(i).copied().is_some_and(is_ident_char) {
        i += 1;
    }
    i
}

fn digits_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while bytes
        .get(i)
        .copied()
        .is_some_and(|b| b.is_ascii_digit() || b == b'_')
    {
        i += 1;
    }
    i
}

fn number(bytes: &[u8], start: usize) -> (SyntaxKind, usize) {
    let at = |i: usize| bytes.get(i).copied();
    let mut i = digits_end(bytes, start);
    let mut kind = SyntaxKind::IntLiteral;
    if at(i) == Some(b'.') && at(i + 1).is_some_and(|b| b.is_ascii_digit()) {
        i = digits_end(bytes, i + 1);
        kind = SyntaxKind::RealLiteral;
    }
    if matches!(at(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(at(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if at(j).is_some_and(|b| b.is_ascii_digit()) {
            i = digits_end(bytes, j);
            kind = SyntaxKind::RealLiteral;
        }
    }
    for unit in [&b"ms"[..], b"us", b"ns", b"ps", b"fs", b"s"] {
        if bytes[i..].starts_with(unit) && !at(i + unit.len()).is_some_and(is_ident_char) {
            return (SyntaxKind::TimeLiteral, i + unit.len());
        }
    }
    (kind, i)
}

/// Tokens and diagnostics of a whole file, from [`lex`].
#[derive(Clone, Debug, Default)]
pub struct Lexed {
    /// Every token, trivia included; their texts concatenate to the input.
    pub tokens: Vec<Token>,
    /// Lexical errors.
    pub diagnostics: Vec<Diagnostic>,
}

/// Lexes a whole file without preprocessing. `` `begin_keywords`` and
/// `` `end_keywords`` still switch the keyword set.
pub fn lex(text: &str, file: FileId, version: KeywordVersion) -> Lexed {
    let mut lexer = Lexer::new(file, 0, text.len());
    let mut versions = vec![version];
    let mut begin_pending = false;
    let mut out = Lexed::default();
    loop {
        let current = versions.last().copied().unwrap_or(version);
        let tok = lexer.next_token(text, current);
        if tok.kind == SyntaxKind::Eof {
            break;
        }
        let tok_text = text.get(tok.span.range()).unwrap_or("");
        match tok.kind {
            SyntaxKind::Directive if tok_text == "`begin_keywords" => begin_pending = true,
            SyntaxKind::Directive if tok_text == "`end_keywords" => {
                if versions.len() > 1 {
                    versions.pop();
                }
            }
            SyntaxKind::StringLiteral if begin_pending => {
                begin_pending = false;
                let spec = tok_text.trim_matches('"');
                if let Some(v) = KeywordVersion::from_spec(spec) {
                    versions.push(v);
                }
            }
            k if !k.is_trivia() => begin_pending = false,
            _ => {}
        }
        out.tokens.push(tok);
    }
    out.diagnostics = lexer.take_diagnostics();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use verilox_span::SourceDb;

    fn kinds(src: &str) -> Vec<(SyntaxKind, String)> {
        let mut db = SourceDb::new();
        let f = db.add("t", src);
        lex(src, f, KeywordVersion::default())
            .tokens
            .into_iter()
            .filter(|t| !t.kind.is_trivia())
            .map(|t| (t.kind, db.text(t.span).to_string()))
            .collect()
    }

    fn codes(src: &str) -> Vec<&'static str> {
        let mut db = SourceDb::new();
        let f = db.add("t", src);
        lex(src, f, KeywordVersion::default())
            .diagnostics
            .iter()
            .map(|d| d.code.as_str())
            .collect()
    }

    use SyntaxKind::*;

    #[test]
    fn round_trips() {
        let src = "module m; /* c */ // x\r\n\tassign a = 8 'h FF;\n\x0c\"s\\\"\" `define X 1 \\\n";
        let mut db = SourceDb::new();
        let f = db.add("t", src);
        let lexed = lex(src, f, KeywordVersion::default());
        let joined: String = lexed.tokens.iter().map(|t| db.text(t.span)).collect();
        assert_eq!(joined, src);
    }

    #[test]
    fn based_literals_with_spaces() {
        assert_eq!(
            kinds("8 'h FF 4'b10x1 'sd5 32'SHff"),
            vec![
                (IntLiteral, "8".into()),
                (IntegerBase, "'h".into()),
                (BasedDigits, "FF".into()),
                (IntLiteral, "4".into()),
                (IntegerBase, "'b".into()),
                (BasedDigits, "10x1".into()),
                (IntegerBase, "'sd".into()),
                (BasedDigits, "5".into()),
                (IntLiteral, "32".into()),
                (IntegerBase, "'SH".into()),
                (BasedDigits, "ff".into()),
            ]
        );
    }

    #[test]
    fn apostrophe_forms() {
        assert_eq!(
            kinds("'0 '1 'x 'z '{a} int'(x)"),
            vec![
                (UnbasedUnsized, "'0".into()),
                (UnbasedUnsized, "'1".into()),
                (UnbasedUnsized, "'x".into()),
                (UnbasedUnsized, "'z".into()),
                (ApostropheBrace, "'{".into()),
                (Ident, "a".into()),
                (RBrace, "}".into()),
                (KwInt, "int".into()),
                (Apostrophe, "'".into()),
                (LParen, "(".into()),
                (Ident, "x".into()),
                (RParen, ")".into()),
            ]
        );
    }

    #[test]
    fn numbers_reals_times() {
        assert_eq!(
            kinds("1_000 1.5e3 2E10 1e-3 10ns 2.5us 1s 3step"),
            vec![
                (IntLiteral, "1_000".into()),
                (RealLiteral, "1.5e3".into()),
                (RealLiteral, "2E10".into()),
                (RealLiteral, "1e-3".into()),
                (TimeLiteral, "10ns".into()),
                (TimeLiteral, "2.5us".into()),
                (TimeLiteral, "1s".into()),
                (IntLiteral, "3".into()),
                (Ident, "step".into()),
            ]
        );
    }

    #[test]
    fn longest_match_operators() {
        let got: Vec<_> = kinds("<<<= ==? <-> +: -: :: |-> @(*) (* a *) a:/b")
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(
            got,
            vec![
                AShlEq,
                EqEqQuestion,
                DoubleArrow,
                PlusColon,
                MinusColon,
                ColonColon,
                PipeArrow,
                At,
                LParen,
                Star,
                RParen,
                AttrOpen,
                Ident,
                AttrClose,
                Ident,
                ColonSlash,
                Ident
            ]
        );
    }

    #[test]
    fn directives_and_macros() {
        assert_eq!(
            kinds("`define `FOO `\" `` `\\`\""),
            vec![
                (Directive, "`define".into()),
                (MacroUsage, "`FOO".into()),
                (MacroQuote, "`\"".into()),
                (MacroPaste, "``".into()),
                (MacroEscapedQuote, "`\\`\"".into()),
            ]
        );
    }

    #[test]
    fn escaped_and_system_identifiers() {
        assert_eq!(
            kinds("\\a[0] $clog2 $"),
            vec![
                (EscapedIdent, "\\a[0]".into()),
                (SystemIdent, "$clog2".into()),
                (Dollar, "$".into()),
            ]
        );
    }

    #[test]
    fn begin_keywords_switches_set() {
        let got = kinds("`begin_keywords \"1364-2005\" logic `end_keywords logic");
        assert_eq!(got[2], (Ident, "logic".into()));
        assert_eq!(got[4], (KwLogic, "logic".into()));
    }

    #[test]
    fn attribute_parens_do_not_depend_on_earlier_text() {
        let a = kinds("@(* ) a @(*) b (* k *)");
        let got: Vec<_> = a.into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            got,
            vec![
                At, LParen, Star, RParen, Ident, At, LParen, Star, RParen, Ident, AttrOpen, Ident,
                AttrClose
            ]
        );
    }

    #[test]
    fn triple_quoted_strings() {
        assert_eq!(
            kinds("\"\"\"a\n\"b\"\n\"\"\" x"),
            vec![
                (StringLiteral, "\"\"\"a\n\"b\"\n\"\"\"".into()),
                (Ident, "x".into())
            ]
        );
        assert_eq!(codes("\"\"\"never"), vec!["E-UNTERMINATED-STRING"]);
    }

    #[test]
    fn errors() {
        assert_eq!(codes("4'b102"), vec!["E-BAD-DIGIT"]);
        assert_eq!(codes("0'h1"), vec!["E-BAD-LITERAL-SIZE"]);
        assert_eq!(codes("\"abc\n"), vec!["E-UNTERMINATED-STRING"]);
        assert_eq!(codes("/* x"), vec!["E-UNTERMINATED-COMMENT"]);
        assert_eq!(codes("a \u{a7} b"), vec!["E-UNEXPECTED-CHAR"]);
        assert!(codes("8'hDEAD_beef 'dx 4'b1x?z 12'o7_7").is_empty());
        assert_eq!(codes("'d1x"), vec!["E-BAD-DIGIT"]);
    }
}
