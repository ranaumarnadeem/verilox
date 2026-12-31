// SPDX-License-Identifier: Apache-2.0
mod expr;
mod items;
mod stmt;
mod types;

use std::num::NonZeroU32;

use verilox_diag::{Code, Diagnostic};
use verilox_span::{SourceDb, Span};

use crate::kind::SyntaxKind::{self, *};
use crate::preprocess::{ExpansionId, PpToken, Preprocessed};

pub(crate) use items::source_file;

/// Kept to eight bytes: a large file has one event per token and node.
pub(crate) enum Event {
    Start {
        kind: SyntaxKind,
        forward_parent: Option<NonZeroU32>,
    },
    Finish,
    Token,
    Tombstone,
}

/// The significant tokens of a preprocessed stream.
pub(crate) struct Input<'a> {
    pub(crate) kinds: Vec<SyntaxKind>,
    /// Their numbers in the stream.
    pub(crate) numbers: &'a [u32],
    pub(crate) pp: &'a Preprocessed,
    pub(crate) db: &'a SourceDb,
    pub(crate) eof: Span,
}

impl Input<'_> {
    fn token(&self, at: usize) -> Option<&PpToken> {
        let number = self.numbers.get(at)?;
        self.pp.tokens.get(*number as usize)
    }
}

/// Deepest nesting of expressions, data types, statements and module items
/// the parser descends into; a construct nested deeper is reported and
/// skipped. Keeps the costliest nesting under 1 MiB of stack in a debug
/// build, half of a default 2 MiB thread.
const MAX_DEPTH: usize = 512;

/// Kind of a construct that nests, for skipping it past the nesting limit.
#[derive(Clone, Copy)]
pub(crate) enum Nest {
    Expr,
    Type,
    Stmt,
    Item,
}

pub(crate) struct Parser<'a> {
    input: &'a Input<'a>,
    pos: usize,
    pub(crate) events: Vec<Event>,
    pub(crate) diags: Vec<Diagnostic>,
    last_error: Option<usize>,
    errors: usize,
    strict: bool,
    nonsynth: Vec<&'static str>,
    depth: usize,
    /// Whether the outermost construct being parsed already reported its
    /// nesting, so that the siblings of a skipped construct do not repeat it.
    nesting_reported: bool,
}

pub(crate) struct Marker {
    pos: usize,
}

pub(crate) struct CompletedMarker {
    pos: usize,
}

impl Marker {
    pub(crate) fn complete(self, p: &mut Parser, kind: SyntaxKind) -> CompletedMarker {
        if let Some(Event::Start { kind: k, .. }) = p.events.get_mut(self.pos) {
            *k = kind;
        }
        p.events.push(Event::Finish);
        CompletedMarker { pos: self.pos }
    }

    pub(crate) fn abandon(self, p: &mut Parser) {
        if self.pos + 1 == p.events.len() {
            p.events.pop();
        } else if let Some(e) = p.events.get_mut(self.pos) {
            *e = Event::Tombstone;
        }
    }
}

impl CompletedMarker {
    pub(crate) fn kind(&self, p: &Parser) -> SyntaxKind {
        match p.events.get(self.pos) {
            Some(Event::Start { kind, .. }) => *kind,
            _ => Error,
        }
    }

    pub(crate) fn precede(self, p: &mut Parser) -> Marker {
        let m = p.start();
        if let Some(Event::Start { forward_parent, .. }) = p.events.get_mut(self.pos) {
            *forward_parent = u32::try_from(m.pos - self.pos)
                .ok()
                .and_then(NonZeroU32::new);
        }
        m
    }
}

fn describe(kind: SyntaxKind) -> String {
    if kind == Eof {
        "end of file".into()
    } else if kind.is_fixed() {
        format!("'{}'", kind.name())
    } else {
        kind.name().into()
    }
}

/// Keywords that close a construct; lists stop at any of them.
pub(crate) const END_KEYWORDS: &[SyntaxKind] = &[
    KwEnd,
    KwEndmodule,
    KwEndinterface,
    KwEndpackage,
    KwEndprimitive,
    KwEndgenerate,
    KwEndfunction,
    KwEndtask,
    KwEndcase,
    KwJoin,
    KwJoinAny,
    KwJoinNone,
    KwEndprogram,
    KwEndclass,
    KwEndspecify,
    KwEndtable,
    KwEndgroup,
    KwEndproperty,
    KwEndsequence,
    KwEndclocking,
    KwEndchecker,
    KwEndconfig,
];

impl<'a> Parser<'a> {
    pub(crate) fn new(input: &'a Input<'a>, strict: bool) -> Parser<'a> {
        Parser {
            input,
            pos: 0,
            events: Vec::new(),
            diags: Vec::new(),
            last_error: None,
            errors: 0,
            strict,
            nonsynth: Vec::new(),
            depth: 0,
            nesting_reported: false,
        }
    }

    pub(crate) fn nth(&self, n: usize) -> SyntaxKind {
        self.input.kinds.get(self.pos + n).copied().unwrap_or(Eof)
    }

    pub(crate) fn current(&self) -> SyntaxKind {
        self.nth(0)
    }

    pub(crate) fn at(&self, kind: SyntaxKind) -> bool {
        self.current() == kind
    }

    pub(crate) fn at_any(&self, kinds: &[SyntaxKind]) -> bool {
        kinds.contains(&self.current())
    }

    pub(crate) fn nth_text(&self, n: usize) -> &str {
        match self.input.token(self.pos + n) {
            Some(t) => self.input.db.text(t.span),
            None => "",
        }
    }

    /// Whether the current token starts where the previous one ends.
    pub(crate) fn joined_to_previous(&self) -> bool {
        if self.pos == 0 {
            return false;
        }
        match (self.input.token(self.pos - 1), self.input.token(self.pos)) {
            (Some(a), Some(b)) => a.span.file == b.span.file && a.span.end == b.span.start,
            _ => false,
        }
    }

    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    pub(crate) fn error_count(&self) -> usize {
        self.errors
    }

    pub(crate) fn start(&mut self) -> Marker {
        let pos = self.events.len();
        self.events.push(Event::Start {
            kind: Error,
            forward_parent: None,
        });
        Marker { pos }
    }

    pub(crate) fn bump(&mut self) {
        if self.pos < self.input.kinds.len() {
            self.events.push(Event::Token);
            self.pos += 1;
        }
    }

    pub(crate) fn eat(&mut self, kind: SyntaxKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Consumes `kind` or reports it missing. A missing closing punctuation
    /// mark is reported right after the previous token, anything else at the
    /// current token.
    pub(crate) fn expect(&mut self, kind: SyntaxKind) -> bool {
        if self.eat(kind) {
            return true;
        }
        let message = format!(
            "expected {}, found {}",
            describe(kind),
            describe(self.current())
        );
        if matches!(kind, Semi | RParen | RBracket | RBrace | Comma | Colon) {
            self.error_after(message);
        } else {
            self.error(message);
        }
        false
    }

    pub(crate) fn error_expected(&mut self, what: &str) {
        let message = format!("expected {what}, found {}", describe(self.current()));
        self.error(message);
    }

    fn push_error(&mut self, at: usize, span: Span, exp: Option<ExpansionId>, message: String) {
        if self.last_error.is_some_and(|last| last >= at) {
            return;
        }
        self.last_error = Some(at);
        self.errors += 1;
        let d = self.with_expansion(Diagnostic::new(Code::ExpectedToken, span, message), exp);
        self.diags.push(d);
    }

    fn with_expansion(&self, mut d: Diagnostic, mut exp: Option<ExpansionId>) -> Diagnostic {
        while let Some(id) = exp {
            let Some(e) = self.input.pp.expansions.get(id.index()) else {
                break;
            };
            d = d.with_note(
                Some(e.use_span),
                format!("in expansion of macro '{}'", e.name),
            );
            exp = e.parent;
        }
        if self.input.db.file(d.span.file).path().is_none() {
            if let Some(span) = d.notes.first().and_then(|n| n.span) {
                d.span = span;
            }
        }
        d
    }

    fn here(&self, n: usize) -> (Span, Option<ExpansionId>) {
        match self.input.token(self.pos + n) {
            Some(t) => (t.span, t.expansion),
            None => (self.input.eof, None),
        }
    }

    pub(crate) fn error(&mut self, message: String) {
        let (span, exp) = self.here(0);
        self.push_error(self.pos, span, exp, message);
    }

    pub(crate) fn error_after(&mut self, message: String) {
        let before = self.pos.checked_sub(1);
        let Some(&PpToken {
            span, expansion, ..
        }) = before.and_then(|k| self.input.token(k))
        else {
            return self.error(message);
        };
        let at_end = Span {
            file: span.file,
            start: span.end,
            end: span.end,
        };
        self.push_error(self.pos, at_end, expansion, message);
    }

    /// Reports an unexpected token and wraps it in an error node.
    pub(crate) fn error_bump(&mut self, what: &str) {
        let message = format!("expected {what}, found {}", describe(self.current()));
        self.error(message);
        if !self.at(Eof) {
            let m = self.start();
            self.bump();
            m.complete(self, Error);
        }
    }

    /// Skips tokens into an error node until one of `stop` or a token that
    /// closes a construct. A `;` is consumed.
    pub(crate) fn recover(&mut self, stop: &[SyntaxKind]) {
        if self.at(Eof) || self.at_any(stop) || self.at_any(END_KEYWORDS) {
            self.eat(Semi);
            return;
        }
        let m = self.start();
        while !self.at(Eof) && !self.at_any(stop) && !self.at_any(END_KEYWORDS) && !self.at(Semi) {
            self.bump();
        }
        m.complete(self, Error);
        self.eat(Semi);
    }

    /// Enters a nested construct, or returns false at the nesting limit. On
    /// true the caller must `ascend` when the construct is done; on false it
    /// calls `skip_nested` instead of parsing the construct.
    pub(crate) fn descend(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            return false;
        }
        self.depth += 1;
        true
    }

    pub(crate) fn ascend(&mut self) {
        self.depth = self.depth.saturating_sub(1);
        if self.depth == 0 {
            self.nesting_reported = false;
        }
    }

    /// Reports a construct nested too deeply and skips it into an error node
    /// without descending: to its end as far as brackets, block keywords and
    /// separators show.
    pub(crate) fn skip_nested(&mut self, nest: Nest) -> Option<CompletedMarker> {
        let what = match nest {
            Nest::Expr => "expression",
            Nest::Type => "data type",
            Nest::Stmt => "statement",
            Nest::Item => "module item",
        };
        if !self.nesting_reported {
            self.nesting_reported = true;
            let (span, exp) = self.here(0);
            let message = format!("{what} nested more than {MAX_DEPTH} levels deep");
            let d = self.with_expansion(Diagnostic::new(Code::NestingDepth, span, message), exp);
            self.diags.push(d);
        }
        self.last_error = Some(self.pos);
        let m = self.start();
        let start = self.pos;
        match nest {
            Nest::Expr => self.skip_expr(),
            Nest::Type => self.skip_type(),
            Nest::Stmt | Nest::Item => self.skip_block(),
        }
        if self.pos == start {
            m.abandon(self);
            None
        } else {
            Some(m.complete(self, Error))
        }
    }

    /// Skips to a separator or closing bracket outside the expression's own
    /// brackets. A `:` ends it unless it closes a `?` of the expression.
    fn skip_expr(&mut self) {
        let mut depth = 0usize;
        let mut open_conditions = 0usize;
        loop {
            let k = self.current();
            if k == Eof || k == Semi || END_KEYWORDS.contains(&k) {
                return;
            }
            match k {
                LParen | LBracket | LBrace | ApostropheBrace => depth += 1,
                RParen | RBracket | RBrace if depth == 0 => return,
                RParen | RBracket | RBrace => depth -= 1,
                Comma | Eq if depth == 0 => return,
                Question if depth == 0 => open_conditions += 1,
                Colon if depth == 0 && open_conditions == 0 => return,
                Colon if depth == 0 => open_conditions -= 1,
                _ => {}
            }
            self.bump();
        }
    }

    /// Skips a type: its leading name or keyword and what follows up to the
    /// declared name, a separator or a closing bracket.
    fn skip_type(&mut self) {
        let mut depth = 0usize;
        let mut prev = Eof;
        loop {
            let k = self.current();
            if k == Eof || END_KEYWORDS.contains(&k) {
                return;
            }
            match k {
                LParen | LBracket | LBrace | ApostropheBrace => depth += 1,
                Semi | Comma | Eq | RParen | RBracket | RBrace if depth == 0 => return,
                Ident | EscapedIdent if depth == 0 && prev != Eof && prev != ColonColon => return,
                RParen | RBracket | RBrace => depth -= 1,
                _ => {}
            }
            prev = k;
            self.bump();
        }
    }

    /// Skips a statement or item: to a `;` or a block end keyword outside its
    /// own brackets and blocks, and on over an `else` branch.
    fn skip_block(&mut self) {
        let mut depth = 0usize;
        let mut prev = Eof;
        loop {
            let k = self.current();
            let block_end = matches!(
                k,
                KwEnd
                    | KwJoin
                    | KwJoinAny
                    | KwJoinNone
                    | KwEndcase
                    | KwEndgenerate
                    | KwEndfunction
                    | KwEndtask
            );
            if k == Eof || (END_KEYWORDS.contains(&k) && !block_end) {
                return;
            }
            let open = match k {
                LParen | LBracket | LBrace | ApostropheBrace => true,
                KwBegin | KwCase | KwCasex | KwCasez | KwGenerate | KwFunction | KwTask => true,
                KwFork => !matches!(prev, KwWait | KwDisable),
                _ => false,
            };
            let close = block_end || matches!(k, RParen | RBracket | RBrace);
            if close && depth == 0 {
                return;
            }
            self.bump();
            prev = k;
            if open {
                depth += 1;
                continue;
            }
            if close {
                depth -= 1;
            }
            if depth > 0 || !(k == Semi || block_end) {
                continue;
            }
            if block_end && self.at(Colon) && is_name_kind(self.nth(1)) {
                self.bump();
                self.bump();
            }
            if !self.eat(KwElse) {
                return;
            }
        }
    }

    pub(crate) fn note_nonsynth(&mut self, key: &'static str, message: &str) {
        if self.nonsynth.contains(&key) {
            return;
        }
        self.nonsynth.push(key);
        let (span, exp) = self.here(0);
        let d = self.with_expansion(Diagnostic::new(Code::NonSynth, span, message), exp);
        self.diags.push(d);
    }

    pub(crate) fn verif_skip(&mut self, what: &str) {
        let (span, exp) = self.here(0);
        let (code, message) = if self.strict {
            (
                Code::VerifSkipStrict,
                format!("{what} is not allowed in strict mode"),
            )
        } else {
            (Code::VerifSkip, format!("skipped {what}"))
        };
        let d = self.with_expansion(Diagnostic::new(code, span, message), exp);
        self.diags.push(d);
    }
}

pub(crate) fn at_name(p: &Parser) -> bool {
    // LRM 23.8: `$unit::name`.
    let unit = || p.at(SystemIdent) && p.nth(1) == ColonColon;
    matches!(p.current(), Ident | EscapedIdent) || unit()
}

pub(crate) fn is_name_kind(k: SyntaxKind) -> bool {
    matches!(k, Ident | EscapedIdent)
}

pub(crate) fn name(p: &mut Parser) -> bool {
    if at_name(p) {
        let m = p.start();
        p.bump();
        m.complete(p, Name);
        true
    } else {
        p.error_expected("identifier");
        false
    }
}

pub(crate) fn end_label(p: &mut Parser) {
    if p.at(Colon) && (is_name_kind(p.nth(1)) || p.nth(1) == KwNew) {
        let m = p.start();
        p.bump();
        p.bump();
        m.complete(p, EndLabel);
    }
}

/// Index after balanced `[...]` groups starting at `i`.
pub(crate) fn skip_dims(p: &Parser, mut i: usize) -> usize {
    while p.nth(i) == LBracket {
        let mut depth = 0usize;
        loop {
            match p.nth(i) {
                LBracket => depth += 1,
                RBracket => {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                Eof => return i,
                _ => {}
            }
            i += 1;
        }
    }
    i
}

/// Index after the balanced `open ... close` group starting at `i`, or `i`
/// when none starts there.
pub(crate) fn skip_group(p: &Parser, mut i: usize, open: SyntaxKind, close: SyntaxKind) -> usize {
    if p.nth(i) != open {
        return i;
    }
    let mut depth = 0usize;
    loop {
        let k = p.nth(i);
        if k == Eof {
            return i;
        }
        i += 1;
        if k == open {
            depth += 1;
        } else if k == close {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
    }
}

/// Index after a possibly scoped type name `a::b` starting at `i`.
pub(crate) fn skip_type_name(p: &Parser, mut i: usize) -> usize {
    let unit = || p.nth(i) == SystemIdent && p.nth(i + 1) == ColonColon;
    if !is_name_kind(p.nth(i)) && !unit() {
        return i;
    }
    i += 1;
    while p.nth(i) == ColonColon && is_name_kind(p.nth(i + 1)) {
        i += 2;
    }
    if p.nth(i) == Hash && p.nth(i + 1) == LParen {
        let mut depth = 0usize;
        i += 1;
        loop {
            match p.nth(i) {
                LParen => depth += 1,
                RParen => {
                    depth -= 1;
                    if depth == 0 {
                        i += 1;
                        break;
                    }
                }
                Eof => return i,
                _ => {}
            }
            i += 1;
        }
    }
    i
}

/// Whether a user-defined type followed by a declared name starts here.
pub(crate) fn user_type_then_name(p: &Parser) -> bool {
    if !at_name(p) {
        return false;
    }
    let i = skip_type_name(p, 0);
    let i = skip_dims(p, i);
    is_name_kind(p.nth(i))
}

const _: () = assert!(std::mem::size_of::<Event>() == 8);
