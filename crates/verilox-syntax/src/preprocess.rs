// SPDX-License-Identifier: Apache-2.0
use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasherDefault, Hasher};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use verilox_diag::{Code, Diagnostic};
use verilox_span::{FileId, SourceDb, Span};

use crate::keywords::KeywordVersion;
use crate::kind::SyntaxKind;
use crate::lexer::{is_directive_name, Lexer, Token};

const MAX_EXPANSION_DEPTH: usize = 256;
const MAX_INCLUDE_DEPTH: usize = 64;
const MAX_COND_DEPTH: usize = 256;
const MAX_EXPANDED_TOKENS: usize = 1_000_000;
/// Both budgets also grow by this much per byte of source read, so that
/// large files with many ordinary macro uses stay within them.
const BUDGET_PER_BYTE: usize = 64;
/// Expansion notes on one diagnostic; deeper chains end with a count.
const MAX_EXPANSION_NOTES: usize = 8;
/// Text made by token pasting and stringification; nesting can double it
/// at every level.
const MAX_GENERATED_BYTES: usize = 1 << 22;

/// A macro defined before preprocessing, as with `+define+NAME=VALUE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Define {
    /// Macro name.
    pub name: String,
    /// Macro text; `None` defines the macro with empty text.
    pub value: Option<String>,
}

/// Preprocessor settings.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Options {
    /// Macros defined before the first file.
    pub defines: Vec<Define>,
    /// `` `include`` search directories, after the including file's directory.
    pub include_dirs: Vec<PathBuf>,
    /// Keyword set used until a `` `begin_keywords``.
    pub keyword_version: KeywordVersion,
}

/// What a token of the preprocessed stream is to later stages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Seen by the parser.
    Significant,
    /// Whitespace and comments around significant tokens.
    Trivia,
    /// Text of a compiler directive.
    Directive,
    /// Text in a conditional branch that is not compiled.
    Inactive,
    /// Text of a macro usage, replaced by its expansion.
    MacroUse,
}

/// Index of an [`Expansion`] in [`Preprocessed::expansions`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExpansionId(NonZeroU32);

impl ExpansionId {
    /// Position in [`Preprocessed::expansions`].
    pub fn index(self) -> usize {
        self.0.get() as usize - 1
    }
}

/// A token of the preprocessed stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PpToken {
    /// Token kind.
    pub kind: SyntaxKind,
    /// Where the text comes from: the source, a macro definition, a macro
    /// argument, or generated text for pasted and stringified tokens.
    pub span: Span,
    /// How later stages treat the token.
    pub role: Role,
    /// The expansion that produced the token; `None` for source text.
    pub expansion: Option<ExpansionId>,
}

/// One macro expansion: the source map entry for its tokens.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Expansion {
    /// Macro name without the backtick.
    pub name: String,
    /// Macro usage, from the name to the closing parenthesis.
    pub use_span: Span,
    /// Expansion that contains the usage, for macros used in macro text.
    pub parent: Option<ExpansionId>,
    /// Macro name in its `` `define``; `None` for predefined macros.
    pub definition: Option<Span>,
}

/// Time unit of a `` `timescale`` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TimeUnit {
    /// Seconds.
    S,
    /// Milliseconds.
    Ms,
    /// Microseconds.
    Us,
    /// Nanoseconds.
    Ns,
    /// Picoseconds.
    Ps,
    /// Femtoseconds.
    Fs,
}

impl TimeUnit {
    fn parse(s: &str) -> Option<TimeUnit> {
        Some(match s {
            "s" => TimeUnit::S,
            "ms" => TimeUnit::Ms,
            "us" => TimeUnit::Us,
            "ns" => TimeUnit::Ns,
            "ps" => TimeUnit::Ps,
            "fs" => TimeUnit::Fs,
            _ => return None,
        })
    }

    /// Spelling such as `ns`.
    pub fn as_str(self) -> &'static str {
        match self {
            TimeUnit::S => "s",
            TimeUnit::Ms => "ms",
            TimeUnit::Us => "us",
            TimeUnit::Ns => "ns",
            TimeUnit::Ps => "ps",
            TimeUnit::Fs => "fs",
        }
    }

    fn exponent(self) -> i32 {
        match self {
            TimeUnit::S => 0,
            TimeUnit::Ms => -3,
            TimeUnit::Us => -6,
            TimeUnit::Ns => -9,
            TimeUnit::Ps => -12,
            TimeUnit::Fs => -15,
        }
    }
}

/// A `` `timescale`` value: 1, 10 or 100 of a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeValue {
    /// 1, 10 or 100.
    pub magnitude: u32,
    /// Unit.
    pub unit: TimeUnit,
}

impl fmt::Display for TimeValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.magnitude, self.unit.as_str())
    }
}

impl TimeValue {
    fn exponent(self) -> i32 {
        let digits = match self.magnitude {
            100 => 2,
            10 => 1,
            _ => 0,
        };
        self.unit.exponent() + digits
    }
}

/// A directive whose effect outlives its line.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventKind {
    /// `` `include`` of a file.
    Include(FileId),
    /// `` `timescale``.
    #[non_exhaustive]
    Timescale {
        /// Time unit.
        unit: TimeValue,
        /// Time precision.
        precision: TimeValue,
    },
    /// `` `default_nettype``: a net type keyword or `none`.
    DefaultNettype(String),
    /// `` `resetall``.
    ResetAll,
    /// `` `celldefine``.
    CellDefine,
    /// `` `endcelldefine``.
    EndCellDefine,
    /// `` `unconnected_drive`` with `pull0` or `pull1`.
    UnconnectedDrive(String),
    /// `` `nounconnected_drive``.
    NoUnconnectedDrive,
    /// `` `line``.
    #[non_exhaustive]
    Line {
        /// Line number of the next line.
        line: u32,
        /// Reported file name.
        name: String,
        /// Level: 0, 1 (entering an include) or 2 (leaving one).
        level: u8,
    },
    /// `` `pragma`` and its name.
    Pragma(String),
    /// `` `begin_keywords``.
    BeginKeywords(KeywordVersion),
    /// `` `end_keywords``.
    EndKeywords,
}

/// A directive with its location and the output position it applies from.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Event {
    /// The directive keyword.
    pub span: Span,
    /// Expansion containing the directive, if it came from macro text.
    pub expansion: Option<ExpansionId>,
    /// Index in [`Preprocessed::tokens`] from which the directive applies.
    #[doc(hidden)]
    pub token: usize,
    /// What the directive does.
    pub kind: EventKind,
}

/// Result of [`preprocess`].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Preprocessed {
    /// The file preprocessing started from.
    pub main: FileId,
    /// Every token in order, trivia, directive text and macro usages included.
    #[doc(hidden)]
    pub tokens: Vec<PpToken>,
    /// Source map of macro expansions.
    pub expansions: Vec<Expansion>,
    /// Directives with lasting effect, in order.
    pub events: Vec<Event>,
    /// Problems found.
    pub diagnostics: Vec<Diagnostic>,
}

impl Preprocessed {
    /// Tokens the parser sees.
    #[doc(hidden)]
    pub fn significant(&self) -> impl Iterator<Item = &PpToken> {
        self.tokens.iter().filter(|t| t.role == Role::Significant)
    }

    /// Text of `file` rebuilt from the stream: every token that is not
    /// expanded text. Equal to the file text.
    pub fn original_text(&self, db: &SourceDb, file: FileId) -> String {
        self.tokens
            .iter()
            .filter(|t| t.expansion.is_none() && t.span.file == file)
            .map(|t| db.text(t.span))
            .collect()
    }

    /// Readable expanded source: significant tokens with line breaks and
    /// indentation taken from the trivia around them. Blank lines and
    /// comments are dropped.
    pub fn expanded_text(&self, db: &SourceDb) -> String {
        let mut out = String::new();
        let mut newline = false;
        let mut space = false;
        let mut indent = String::new();
        for t in &self.tokens {
            if matches!(t.role, Role::MacroUse | Role::Directive) {
                continue;
            }
            let text = db.text(t.span);
            if t.role != Role::Significant {
                match t.kind {
                    SyntaxKind::Newline => {
                        newline = true;
                        indent.clear();
                    }
                    SyntaxKind::Whitespace if newline && indent.is_empty() => {
                        indent = text.replace('\x0c', "")
                    }
                    SyntaxKind::Whitespace => space = true,
                    _ if t.kind.is_trivia() || t.role == Role::Inactive => {
                        if text.contains('\n') {
                            newline = true;
                            indent.clear();
                        } else {
                            space = true;
                        }
                    }
                    _ => {}
                }
                continue;
            }
            if !out.is_empty() {
                if newline {
                    out.push('\n');
                    out.push_str(&indent);
                } else if space {
                    out.push(' ');
                }
            }
            out.push_str(text);
            newline = false;
            space = false;
            indent.clear();
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out
    }
}

/// Preprocesses `main` and everything it includes.
pub fn preprocess(db: &mut SourceDb, main: FileId, options: &Options) -> Preprocessed {
    preprocess_next(db, main, options, &mut UnitMacros::default())
}

/// Preprocesses files in order as one compilation unit (LRM 3.12.1): a
/// macro defined in a file is defined in the files after it. The other
/// directives apply to the file they are in.
pub fn preprocess_all(db: &mut SourceDb, files: &[FileId], options: &Options) -> Vec<Preprocessed> {
    let mut unit = UnitMacros::default();
    files
        .iter()
        .map(|&f| preprocess_next(db, f, options, &mut unit))
        .collect()
}

/// What the files of a compilation unit leave to the files after them.
#[derive(Debug, Default)]
pub struct UnitMacros {
    /// `None` before the first file.
    macros: Option<HashMap<String, Rc<MacroDef>>>,
    inactive: InactiveText,
}

/// Where inactive text starts, and the start of the line that ends it. What
/// ends it does not depend on macros, so a header whose guard is set is read
/// only once.
type InactiveText = HashMap<(FileId, usize), usize>;

/// Preprocesses one more file of the compilation unit that `unit` is of.
pub fn preprocess_next(
    db: &mut SourceDb,
    main: FileId,
    options: &Options,
    unit: &mut UnitMacros,
) -> Preprocessed {
    let known = unit.macros.take();
    let first = known.is_none();
    let generated = db.add("<generated>", "");
    let cmdline = db.add("<command line>", "");
    let mut pp = Pp {
        db,
        options,
        sources: Vec::new(),
        pushback: Vec::new(),
        macros: known.unwrap_or_default(),
        inactive_text: std::mem::take(&mut unit.inactive),
        conds: Vec::new(),
        versions: vec![options.keyword_version],
        out: Vec::new(),
        expansions: Vec::new(),
        events: Vec::new(),
        diags: Vec::new(),
        generated,
        event_token: None,
        cond_depth: 0,
        translate_off: None,
        defer_lex: 0,
        pending_lex: Vec::new(),
        pending_at: HashMap::default(),
        expanded_tokens: 0,
        budget_reported: false,
        generated_full: false,
        input_bytes: 0,
        copied: 0,
    };
    if first {
        for d in &options.defines {
            pp.define_cmdline(cmdline, d);
        }
    }
    let end = pp.db.file(main).text().len();
    pp.input_bytes = end;
    pp.sources.push(Source::File {
        lexer: Lexer::new(main, 0, end),
    });
    pp.run(0);
    if let Some((span, _)) = pp.translate_off.take() {
        pp.diags.push(Diagnostic::new(
            Code::TranslateOff,
            span,
            "translate_off without a matching translate_on; the rest of the file is skipped",
        ));
    }
    for cond in std::mem::take(&mut pp.conds) {
        pp.diags.push(Diagnostic::new(
            Code::UnterminatedConditional,
            cond.span,
            format!("`{} without a matching `endif", cond.name),
        ));
    }
    unit.macros = Some(pp.macros);
    unit.inactive = pp.inactive_text;
    Preprocessed {
        main,
        tokens: pp.out,
        expansions: pp.expansions,
        events: pp.events,
        diagnostics: pp.diags,
    }
}

#[derive(Clone, Copy, Debug)]
struct Raw {
    tok: Token,
    exp: Option<ExpansionId>,
}

impl Raw {
    fn kind(self) -> SyntaxKind {
        self.tok.kind
    }
}

#[derive(Debug)]
struct MacroDef {
    params: Option<Vec<Param>>,
    body: Vec<Token>,
    definition: Option<Span>,
}

#[derive(Debug)]
struct Param {
    name: String,
    default: Option<Vec<Token>>,
}

enum Source {
    File {
        lexer: Lexer,
    },
    Tokens {
        toks: Vec<Raw>,
        pos: usize,
        macro_name: Option<Rc<str>>,
    },
}

struct Cond {
    name: &'static str,
    span: Span,
    active: bool,
    taken: bool,
    parent_active: bool,
    has_else: bool,
    /// Start of the inactive text being read, unless its end is known.
    inactive_from: Option<(FileId, usize)>,
}

struct Pieces {
    out: Vec<Raw>,
    paste: bool,
    chain: Option<String>,
    /// Where a comment opened by a pasted `/*` starts in `out`.
    comment: Option<usize>,
    id: ExpansionId,
}

struct Pp<'a> {
    db: &'a mut SourceDb,
    options: &'a Options,
    sources: Vec<Source>,
    pushback: Vec<Raw>,
    macros: HashMap<String, Rc<MacroDef>>,
    inactive_text: InactiveText,
    conds: Vec<Cond>,
    versions: Vec<KeywordVersion>,
    out: Vec<PpToken>,
    expansions: Vec<Expansion>,
    events: Vec<Event>,
    diags: Vec<Diagnostic>,
    generated: FileId,
    event_token: Option<usize>,
    cond_depth: usize,
    /// Start of a region a `translate_off` comment opened, and the word
    /// that closes it.
    translate_off: Option<(Span, &'static str)>,
    defer_lex: usize,
    /// Lexer diagnostics held back inside macro arguments, in lexing order,
    /// with the span of their token; `None` once released.
    pending_lex: Vec<Option<(Span, Diagnostic)>>,
    /// Slots of `pending_lex` by the span of the token they were lexed with.
    pending_at: HashMap<Span, Vec<usize>, BuildHasherDefault<SpanHasher>>,
    expanded_tokens: usize,
    budget_reported: bool,
    generated_full: bool,
    input_bytes: usize,
    /// Argument tokens the last substitution copied into its output.
    copied: usize,
}

/// Multiplicative hasher for span keys, which every emitted token looks up.
#[derive(Default)]
struct SpanHasher(u64);

impl Hasher for SpanHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u32(u32::from(b));
        }
    }

    fn write_u32(&mut self, n: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(n)).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    // The multiplication leaves the low bits weak; the table indexes by them.
    fn finish(&self) -> u64 {
        self.0.rotate_left(26)
    }
}

fn is_name(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::Ident | SyntaxKind::EscapedIdent) || kind.is_keyword()
}

fn is_space(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::Whitespace
            | SyntaxKind::LineComment
            | SyntaxKind::BlockComment
            | SyntaxKind::LineContinuation
    )
}

/// The two marks of a `(*` or `*)` that belongs to no attribute.
fn split_pair(raw: Raw, kinds: (SyntaxKind, SyntaxKind)) -> (Raw, Raw) {
    let (mut first, mut second) = (raw, raw);
    first.tok.kind = kinds.0;
    first.tok.span.end = raw.tok.span.start + 1;
    second.tok.kind = kinds.1;
    second.tok.span.start = raw.tok.span.start + 1;
    (first, second)
}

fn trim(toks: &[Raw]) -> Vec<Raw> {
    let start = toks.iter().position(|t| !t.kind().is_trivia());
    let end = toks.iter().rposition(|t| !t.kind().is_trivia());
    match (start, end) {
        (Some(s), Some(e)) => toks[s..=e].to_vec(),
        _ => Vec::new(),
    }
}

fn trim_tokens(toks: &[Token]) -> Vec<Token> {
    let start = toks.iter().position(|t| !t.kind.is_trivia());
    let end = toks.iter().rposition(|t| !t.kind.is_trivia());
    match (start, end) {
        (Some(s), Some(e)) => toks[s..=e].to_vec(),
        _ => Vec::new(),
    }
}

impl Pp<'_> {
    fn version(&self) -> KeywordVersion {
        self.versions
            .last()
            .copied()
            .unwrap_or(self.options.keyword_version)
    }

    fn inactive(&self) -> bool {
        self.translate_off.is_some() || self.conds.last().is_some_and(|c| !c.active)
    }

    /// A comment `// synthesis translate_off` and its kin, as slang reads
    /// them by default, opens a region of skipped text, and the matching
    /// `translate_on` closes it.
    fn translate_pragma(&mut self, raw: Raw) {
        const FORMATS: [(&str, &str, &str); 6] = [
            ("pragma", "synthesis_off", "synthesis_on"),
            ("pragma", "translate_off", "translate_on"),
            ("synopsys", "synthesis_off", "synthesis_on"),
            ("synopsys", "translate_off", "translate_on"),
            ("synthesis", "translate_off", "translate_on"),
            ("xilinx", "translate_off", "translate_on"),
        ];
        if raw.exp.is_some() || self.conds.last().is_some_and(|c| !c.active) {
            return;
        }
        let text = self.text(raw.tok);
        let body = text
            .trim_start_matches(['/', '*'])
            .trim_end_matches(['/', '*']);
        let mut words = body.split_whitespace();
        let (Some(common), Some(word)) = (words.next(), words.next()) else {
            return;
        };
        match self.translate_off {
            None => {
                let opens = FORMATS
                    .iter()
                    .find(|(c, start, _)| *c == common && *start == word);
                if let Some((_, _, end)) = opens {
                    self.translate_off = Some((raw.tok.span, end));
                }
            }
            Some((_, end)) => {
                if word == end && FORMATS.iter().any(|(c, _, e)| *c == common && *e == end) {
                    self.translate_off = None;
                }
            }
        }
    }

    fn text(&self, tok: Token) -> String {
        self.db.text(tok.span).to_string()
    }

    fn emit(&mut self, raw: Raw, role: Role) {
        if !self.pending_at.is_empty() && !matches!(role, Role::Inactive | Role::MacroUse) {
            if let Some(slots) = self.pending_at.remove(&raw.tok.span) {
                for i in slots {
                    if let Some((_, d)) = self.pending_lex.get_mut(i).and_then(Option::take) {
                        self.diags.push(d);
                    }
                }
                if self.pending_at.is_empty() && self.defer_lex == 0 {
                    self.pending_lex.clear();
                }
            }
        }
        self.out.push(PpToken {
            kind: raw.tok.kind,
            span: raw.tok.span,
            role,
            expansion: raw.exp,
        });
    }

    fn diag(&mut self, code: Code, raw: Raw, message: String) {
        let mut d = Diagnostic::new(code, raw.tok.span, message);
        let mut exp = raw.exp;
        let mut shown = 0;
        while let Some(id) = exp {
            let Some(e) = self.expansions.get(id.index()) else {
                break;
            };
            if shown == MAX_EXPANSION_NOTES {
                let rest = self.chain(exp).count();
                d = d.with_note(None, format!("and {rest} more macro expansions"));
                break;
            }
            d = d.with_note(
                Some(e.use_span),
                format!("in expansion of macro '{}'", e.name),
            );
            shown += 1;
            exp = e.parent;
        }
        if d.span.file == self.generated {
            if let Some(span) = d.notes.first().and_then(|n| n.span) {
                d.span = span;
            }
        }
        self.diags.push(d);
    }

    /// Lexer errors are dropped in inactive text. Inside macro arguments they
    /// wait until their token is compiled, since an `` `ifdef`` in the
    /// arguments may still make it inactive.
    fn lex_diags(&mut self, tok: Token, diags: Vec<Diagnostic>, inactive: bool) {
        if inactive {
            return;
        }
        if self.defer_lex == 0 {
            self.diags.extend(diags);
            return;
        }
        for d in diags {
            let slots = self.pending_at.entry(tok.span).or_default();
            slots.push(self.pending_lex.len());
            self.pending_lex.push(Some((tok.span, d)));
        }
    }

    /// Reports the held-back lexer diagnostics from slot `mark` on.
    fn release_from(&mut self, mark: usize) {
        let tail = self.pending_lex.split_off(mark.min(self.pending_lex.len()));
        for (span, d) in tail.into_iter().flatten() {
            if let Some(slots) = self.pending_at.get_mut(&span) {
                slots.retain(|&i| i < mark);
                if slots.is_empty() {
                    self.pending_at.remove(&span);
                }
            }
            self.diags.push(d);
        }
        if self.pending_at.is_empty() {
            self.pending_lex.clear();
        }
    }

    fn next_raw(&mut self, floor: usize) -> Option<Raw> {
        if let Some(r) = self.pushback.pop() {
            return Some(r);
        }
        loop {
            if self.sources.len() <= floor {
                return None;
            }
            let inactive = self.inactive();
            let version = self.version();
            match self.sources.last_mut()? {
                Source::File { lexer } => {
                    let tok = lexer.next_token(self.db.file(lexer.file()).text(), version);
                    let diags = lexer.take_diagnostics();
                    self.lex_diags(tok, diags, inactive);
                    if tok.kind == SyntaxKind::Eof {
                        self.sources.pop();
                        continue;
                    }
                    return Some(Raw { tok, exp: None });
                }
                Source::Tokens { toks, pos, .. } => {
                    if let Some(r) = toks.get(*pos).copied() {
                        *pos += 1;
                        return Some(r);
                    }
                    self.sources.pop();
                }
            }
        }
    }

    fn next_in_top(&mut self) -> Option<Raw> {
        if let Some(r) = self.pushback.pop() {
            return Some(r);
        }
        let inactive = self.inactive();
        let version = self.version();
        match self.sources.last_mut()? {
            Source::File { lexer } => {
                let tok = lexer.next_token(self.db.file(lexer.file()).text(), version);
                let diags = lexer.take_diagnostics();
                self.lex_diags(tok, diags, inactive);
                (tok.kind != SyntaxKind::Eof).then_some(Raw { tok, exp: None })
            }
            Source::Tokens { toks, pos, .. } => {
                let r = toks.get(*pos).copied()?;
                *pos += 1;
                Some(r)
            }
        }
    }

    /// Next token of the current source that is not whitespace or a comment;
    /// skipped trivia is emitted with `role`.
    fn next_arg(&mut self, role: Role) -> Option<Raw> {
        loop {
            let r = self.next_in_top()?;
            if is_space(r.kind()) {
                self.emit(r, role);
            } else {
                return Some(r);
            }
        }
    }

    fn finish_line(&mut self, role: Role) {
        while let Some(r) = self.next_in_top() {
            if r.kind() == SyntaxKind::Newline {
                self.emit(r, Role::Trivia);
                return;
            }
            self.emit(r, role);
        }
    }

    fn run(&mut self, floor: usize) {
        while let Some(raw) = self.next_raw(floor) {
            self.step(raw, floor);
        }
    }

    fn step(&mut self, raw: Raw, floor: usize) {
        if matches!(
            raw.kind(),
            SyntaxKind::LineComment | SyntaxKind::BlockComment
        ) {
            let off = self.translate_off.is_some();
            self.translate_pragma(raw);
            if off && self.translate_off.is_none() {
                self.emit(raw, Role::Trivia);
                return;
            }
        }
        match raw.kind() {
            SyntaxKind::Directive => {
                let name = self.text(raw.tok);
                let name = name.trim_start_matches('`');
                if matches!(name, "ifdef" | "ifndef" | "elsif" | "else" | "endif") {
                    self.conditional(raw, name);
                } else if self.inactive() {
                    self.emit(raw, Role::Inactive);
                } else {
                    self.directive(raw, name, floor);
                }
            }
            _ if self.inactive() => self.emit(raw, Role::Inactive),
            SyntaxKind::MacroUsage => self.expand(raw, floor),
            k if k.is_trivia() => self.emit(raw, Role::Trivia),
            _ => self.emit(raw, Role::Significant),
        }
    }

    fn event(&mut self, raw: Raw, kind: EventKind) {
        let token = self.event_token.unwrap_or(self.out.len());
        self.events.push(Event {
            span: raw.tok.span,
            expansion: raw.exp,
            token,
            kind,
        });
    }

    fn bad_directive(&mut self, raw: Raw, message: impl Into<String>) {
        self.diag(Code::BadDirective, raw, message.into());
    }

    fn conditional(&mut self, raw: Raw, name: &str) {
        let report = match name {
            "ifdef" | "ifndef" => !self.inactive(),
            _ => self.conds.last().is_none_or(|c| c.parent_active),
        };
        let role = if report {
            Role::Directive
        } else {
            Role::Inactive
        };
        if !matches!(name, "ifdef" | "ifndef") {
            self.leave_text(raw);
        }
        self.emit(raw, role);
        match name {
            "ifdef" | "ifndef" => {
                let cond = self.condition(raw, role, report);
                let value = match cond {
                    Some(c) => c != (name == "ifndef"),
                    None => false,
                };
                self.conds.push(Cond {
                    name: if name == "ifdef" { "ifdef" } else { "ifndef" },
                    span: raw.tok.span,
                    active: report && value,
                    taken: value,
                    parent_active: report,
                    has_else: false,
                    inactive_from: None,
                });
                self.enter_text();
            }
            "elsif" => {
                let Some(top) = self.conds.last() else {
                    self.diag(
                        Code::StrayDirective,
                        raw,
                        "`elsif without a matching `ifdef".into(),
                    );
                    self.condition(raw, Role::Directive, false);
                    return;
                };
                let parent_active = top.parent_active;
                let open = parent_active && !top.taken;
                if top.has_else && parent_active {
                    self.bad_directive(raw, "`elsif after `else");
                }
                let cond = self.condition(raw, role, open);
                if let Some(top) = self.conds.last_mut() {
                    let value = cond.unwrap_or(false);
                    top.active = open && value;
                    top.taken |= top.active;
                }
                self.enter_text();
            }
            "else" => {
                let Some(top) = self.conds.last_mut() else {
                    self.diag(
                        Code::StrayDirective,
                        raw,
                        "`else without a matching `ifdef".into(),
                    );
                    return;
                };
                let repeated = top.has_else && top.parent_active;
                top.active = top.parent_active && !top.taken;
                top.taken = true;
                top.has_else = true;
                if repeated {
                    self.bad_directive(raw, "second `else for the same `ifdef");
                }
                self.enter_text();
            }
            _ => {
                if self.conds.pop().is_none() {
                    self.diag(
                        Code::StrayDirective,
                        raw,
                        "`endif without a matching `ifdef".into(),
                    );
                }
            }
        }
    }

    /// At the start of the text of a branch: skips text that is inactive
    /// again up to the line that ends it.
    fn enter_text(&mut self) {
        let (Some(cond), Some(Source::File { lexer })) =
            (self.conds.last_mut(), self.sources.last_mut())
        else {
            return;
        };
        if cond.active || !cond.parent_active || !self.pushback.is_empty() {
            return;
        }
        let from = (lexer.file(), lexer.position());
        let Some(&end) = self.inactive_text.get(&from) else {
            cond.inactive_from = Some(from);
            return;
        };
        lexer.skip_to(end);
        let tok = Token {
            kind: SyntaxKind::InactiveTrivia,
            span: Span::new(from.0, from.1, end),
        };
        self.emit(Raw { tok, exp: None }, Role::Inactive);
    }

    /// At the directive that ends the text of a branch: remembers the last
    /// line break in it, when all of it was inactive text of one file.
    fn leave_text(&mut self, raw: Raw) {
        let from = self.conds.last_mut().and_then(|c| c.inactive_from.take());
        let Some((file, start)) = from.filter(|(f, _)| *f == raw.tok.span.file) else {
            return;
        };
        let inside = |t: &&PpToken| t.span.file == file && t.span.start as usize >= start;
        let mut text = self.out.iter().rev().take_while(inside);
        if let Some(newline) = text.find(|t| t.kind == SyntaxKind::Newline) {
            let end = newline.span.end as usize;
            self.inactive_text.insert((file, start), end);
        }
    }

    /// Parses an `` `ifdef`` condition: a macro name or a parenthesized
    /// expression of names with `!`, `&&`, `||`, `->` and `<->`.
    fn condition(&mut self, raw: Raw, role: Role, report: bool) -> Option<bool> {
        let value = self.cond_primary(role);
        if value.is_none() {
            if report {
                self.bad_directive(
                    raw,
                    format!("malformed condition after {}", self.text(raw.tok)),
                );
            }
            self.finish_line(role);
        }
        value
    }

    fn cond_primary(&mut self, role: Role) -> Option<bool> {
        let t = self.next_arg(role)?;
        match t.kind() {
            SyntaxKind::LParen => {
                self.emit(t, role);
                let v = self.cond_expr(role)?;
                let close = self.next_arg(role)?;
                if close.kind() != SyntaxKind::RParen {
                    self.pushback.push(close);
                    return None;
                }
                self.emit(close, role);
                Some(v)
            }
            k if is_name(k) => {
                self.emit(t, role);
                let name = self.text(t.tok);
                Some(self.macros.contains_key(&name))
            }
            _ => {
                self.pushback.push(t);
                None
            }
        }
    }

    fn cond_expr(&mut self, role: Role) -> Option<bool> {
        if self.cond_depth >= MAX_COND_DEPTH {
            return None;
        }
        self.cond_depth += 1;
        let v = self.cond_implication(role);
        self.cond_depth -= 1;
        v
    }

    fn cond_implication(&mut self, role: Role) -> Option<bool> {
        let left = self.cond_or(role)?;
        let t = self.next_arg(role)?;
        match t.kind() {
            SyntaxKind::Arrow => {
                self.emit(t, role);
                let right = self.cond_expr(role)?;
                Some(!left || right)
            }
            SyntaxKind::DoubleArrow => {
                self.emit(t, role);
                let right = self.cond_expr(role)?;
                Some(left == right)
            }
            _ => {
                self.pushback.push(t);
                Some(left)
            }
        }
    }

    fn cond_or(&mut self, role: Role) -> Option<bool> {
        let mut v = self.cond_and(role)?;
        loop {
            let t = self.next_arg(role)?;
            if t.kind() != SyntaxKind::PipePipe {
                self.pushback.push(t);
                return Some(v);
            }
            self.emit(t, role);
            let r = self.cond_and(role)?;
            v = v || r;
        }
    }

    fn cond_and(&mut self, role: Role) -> Option<bool> {
        let mut v = self.cond_unary(role)?;
        loop {
            let t = self.next_arg(role)?;
            if t.kind() != SyntaxKind::AmpAmp {
                self.pushback.push(t);
                return Some(v);
            }
            self.emit(t, role);
            let r = self.cond_unary(role)?;
            v = v && r;
        }
    }

    fn cond_unary(&mut self, role: Role) -> Option<bool> {
        if self.cond_depth >= MAX_COND_DEPTH {
            return None;
        }
        let t = self.next_arg(role)?;
        if t.kind() == SyntaxKind::Bang {
            self.emit(t, role);
            self.cond_depth += 1;
            let v = self.cond_unary(role).map(|v| !v);
            self.cond_depth -= 1;
            return v;
        }
        self.pushback.push(t);
        self.cond_primary(role)
    }

    fn directive(&mut self, raw: Raw, name: &str, floor: usize) {
        if matches!(name, "__FILE__" | "__LINE__") {
            self.builtin(raw, name);
            return;
        }
        self.emit(raw, Role::Directive);
        match name {
            "define" => self.define(raw),
            "undef" => {
                if let Some(t) = self.directive_name(raw, "`undef needs a macro name") {
                    let name = self.text(t.tok);
                    self.macros.remove(&name);
                }
            }
            "undefineall" => self.macros.clear(),
            "include" => self.include(raw, floor),
            "timescale" => self.timescale(raw, floor),
            "default_nettype" => {
                const NETS: &[&str] = &[
                    "wire", "tri", "tri0", "tri1", "wand", "triand", "wor", "trior", "trireg",
                    "uwire", "none",
                ];
                match self.word_arg(NETS, floor) {
                    Some(w) => self.event(raw, EventKind::DefaultNettype(w)),
                    None => self.bad_directive(raw, "`default_nettype expects a net type or none"),
                }
            }
            "unconnected_drive" => match self.word_arg(&["pull0", "pull1"], floor) {
                Some(w) => self.event(raw, EventKind::UnconnectedDrive(w)),
                None => self.bad_directive(raw, "`unconnected_drive expects pull0 or pull1"),
            },
            "nounconnected_drive" => self.event(raw, EventKind::NoUnconnectedDrive),
            "resetall" => {
                self.event(raw, EventKind::ResetAll);
            }
            "celldefine" => self.event(raw, EventKind::CellDefine),
            "endcelldefine" => self.event(raw, EventKind::EndCellDefine),
            "line" => self.line(raw),
            "pragma" => self.pragma(raw),
            "begin_keywords" => {
                let version = self.next_value(floor).and_then(|t| {
                    if t.kind() != SyntaxKind::StringLiteral {
                        self.pushback.push(t);
                        return None;
                    }
                    self.emit(t, Role::Directive);
                    KeywordVersion::from_spec(self.text(t.tok).trim_matches('"'))
                });
                match version {
                    Some(v) => {
                        self.versions.push(v);
                        self.event(raw, EventKind::BeginKeywords(v));
                    }
                    None => self.bad_directive(
                        raw,
                        "`begin_keywords expects a version string such as \"1800-2023\"",
                    ),
                }
            }
            "end_keywords" => {
                if self.versions.len() > 1 {
                    self.versions.pop();
                    self.event(raw, EventKind::EndKeywords);
                } else {
                    self.bad_directive(raw, "`end_keywords without `begin_keywords");
                }
            }
            _ => self.finish_line(Role::Directive),
        }
    }

    fn directive_name(&mut self, raw: Raw, message: &str) -> Option<Raw> {
        match self.next_arg(Role::Directive) {
            Some(t) if is_name(t.kind()) => {
                self.emit(t, Role::Directive);
                Some(t)
            }
            other => {
                if let Some(t) = other {
                    self.pushback.push(t);
                }
                self.bad_directive(raw, message);
                None
            }
        }
    }

    /// Next token of the value of a directive, which may be on a later line or
    /// come from a macro.
    fn next_value(&mut self, floor: usize) -> Option<Raw> {
        loop {
            let r = self.next_raw(floor)?;
            match r.kind() {
                SyntaxKind::MacroUsage => self.expand(r, floor),
                SyntaxKind::Newline => self.emit(r, Role::Trivia),
                k if is_space(k) => self.emit(r, Role::Directive),
                _ => return Some(r),
            }
        }
    }

    fn word_arg(&mut self, allowed: &[&str], floor: usize) -> Option<String> {
        let line = self.out.len();
        let t = self.next_value(floor)?;
        let word = self.text(t.tok);
        let is_here = !self.out[line..]
            .iter()
            .any(|t| t.kind == SyntaxKind::Newline);
        if allowed.contains(&word.as_str()) {
            self.emit(t, Role::Directive);
            Some(word)
        } else if is_here && is_name(t.kind()) {
            self.emit(t, Role::Directive);
            None
        } else {
            self.pushback.push(t);
            None
        }
    }

    fn define_cmdline(&mut self, cmdline: FileId, d: &Define) {
        let value = d.value.clone().unwrap_or_default();
        let span = self.db.append(cmdline, &value);
        self.db.append(cmdline, "\n");
        let mut lexer = Lexer::new(cmdline, span.start as usize, span.end as usize);
        let mut body = Vec::new();
        loop {
            let tok = lexer.next_token(self.db.file(cmdline).text(), self.version());
            if tok.kind == SyntaxKind::Eof {
                break;
            }
            body.push(tok);
        }
        self.diags.extend(lexer.take_diagnostics());
        self.macros.insert(
            d.name.clone(),
            Rc::new(MacroDef {
                params: None,
                body: trim_tokens(&body),
                definition: Some(span),
            }),
        );
    }

    fn define(&mut self, raw: Raw) {
        let Some(name_tok) = self.directive_name(raw, "`define needs a macro name") else {
            self.finish_line(Role::Directive);
            return;
        };
        let name = self.text(name_tok.tok);
        let mut params = None;
        if let Some(next) = self.next_in_top() {
            if next.kind() == SyntaxKind::LParen && next.tok.span.start == name_tok.tok.span.end {
                self.emit(next, Role::Directive);
                match self.params() {
                    Some(p) => params = Some(p),
                    None => {
                        self.bad_directive(
                            name_tok,
                            format!("malformed parameter list of macro '{name}'"),
                        );
                        self.finish_line(Role::Directive);
                        return;
                    }
                }
            } else {
                self.pushback.push(next);
            }
        }
        let mut body = Vec::new();
        while let Some(r) = self.next_in_top() {
            match r.kind() {
                SyntaxKind::Newline => {
                    self.emit(r, Role::Trivia);
                    break;
                }
                SyntaxKind::LineContinuation => {
                    self.emit(r, Role::Directive);
                    body.push(Token {
                        kind: SyntaxKind::Newline,
                        span: r.tok.span,
                    });
                }
                // A backslash ending a `//` comment still continues the macro.
                SyntaxKind::LineComment => {
                    self.emit(r, Role::Directive);
                    let text = self.text(r.tok);
                    if text.trim_end_matches([' ', '\t']).ends_with('\\') {
                        if let Some(nl) = self.next_in_top() {
                            if nl.kind() == SyntaxKind::Newline {
                                self.emit(nl, Role::Directive);
                                body.push(Token {
                                    kind: SyntaxKind::Newline,
                                    span: nl.tok.span,
                                });
                            } else {
                                self.pushback.push(nl);
                            }
                        }
                    }
                }
                SyntaxKind::BlockComment => {
                    self.emit(r, Role::Directive);
                    body.push(Token {
                        kind: SyntaxKind::Whitespace,
                        span: r.tok.span,
                    });
                }
                _ => {
                    self.emit(r, Role::Directive);
                    body.push(r.tok);
                }
            }
        }
        if is_directive_name(&name) {
            self.bad_directive(
                name_tok,
                format!("cannot define a macro named after the directive `{name}"),
            );
            return;
        }
        let def = MacroDef {
            params,
            body: trim_tokens(&body),
            definition: Some(name_tok.tok.span),
        };
        if let Some(old) = self.macros.get(&name).cloned() {
            if !self.same_definition(&old, &def) {
                let mut d = Diagnostic::new(
                    Code::MacroRedefined,
                    name_tok.tok.span,
                    format!("macro '{name}' redefined"),
                );
                if let Some(span) = old.definition {
                    d = d.with_note(Some(span), "previous definition");
                }
                self.diags.push(d);
            }
        }
        self.macros.insert(name, Rc::new(def));
    }

    fn same_definition(&self, a: &MacroDef, b: &MacroDef) -> bool {
        let words = |toks: &[Token]| -> Vec<String> {
            toks.iter()
                .filter(|t| !t.kind.is_trivia())
                .map(|t| self.text(*t))
                .collect()
        };
        let params = |p: &Option<Vec<Param>>| -> Option<Vec<String>> {
            p.as_ref()
                .map(|ps| ps.iter().map(|p| p.name.clone()).collect())
        };
        params(&a.params) == params(&b.params) && words(&a.body) == words(&b.body)
    }

    fn params(&mut self) -> Option<Vec<Param>> {
        let mut params = Vec::new();
        loop {
            let t = self.next_arg(Role::Directive)?;
            match t.kind() {
                SyntaxKind::RParen if params.is_empty() => {
                    self.emit(t, Role::Directive);
                    return Some(params);
                }
                k if is_name(k) => {
                    self.emit(t, Role::Directive);
                    let mut param = Param {
                        name: self.text(t.tok),
                        default: None,
                    };
                    let mut delim = self.next_arg(Role::Directive)?;
                    if delim.kind() == SyntaxKind::Eq {
                        self.emit(delim, Role::Directive);
                        let mut default = Vec::new();
                        let mut depth = 0usize;
                        loop {
                            let d = self.next_in_top()?;
                            match d.kind() {
                                SyntaxKind::Newline => {
                                    self.pushback.push(d);
                                    return None;
                                }
                                SyntaxKind::Comma | SyntaxKind::RParen if depth == 0 => {
                                    delim = d;
                                    break;
                                }
                                SyntaxKind::LParen | SyntaxKind::LBracket | SyntaxKind::LBrace => {
                                    depth += 1
                                }
                                SyntaxKind::RParen | SyntaxKind::RBracket | SyntaxKind::RBrace => {
                                    depth = depth.saturating_sub(1)
                                }
                                _ => {}
                            }
                            self.emit(d, Role::Directive);
                            default.push(d.tok);
                        }
                        param.default = Some(trim_tokens(&default));
                    }
                    params.push(param);
                    match delim.kind() {
                        SyntaxKind::Comma => self.emit(delim, Role::Directive),
                        SyntaxKind::RParen => {
                            self.emit(delim, Role::Directive);
                            return Some(params);
                        }
                        _ => {
                            self.pushback.push(delim);
                            return None;
                        }
                    }
                }
                _ => {
                    self.pushback.push(t);
                    return None;
                }
            }
        }
    }

    /// The expansions a token came through, innermost first.
    fn chain(&self, exp: Option<ExpansionId>) -> impl Iterator<Item = &Expansion> + '_ {
        std::iter::successors(exp.and_then(|id| self.expansions.get(id.index())), |e| {
            e.parent.and_then(|id| self.expansions.get(id.index()))
        })
    }

    fn active_macro(&self, name: &str) -> bool {
        self.sources.iter().any(|s| match s {
            Source::Tokens {
                macro_name: Some(m),
                ..
            } => &**m == name,
            _ => false,
        })
    }

    fn expansion_depth(&self) -> usize {
        self.sources
            .iter()
            .filter(|s| matches!(s, Source::Tokens { .. }))
            .count()
    }

    fn new_expansion(
        &mut self,
        name: &str,
        use_span: Span,
        parent: Option<ExpansionId>,
        definition: Option<Span>,
    ) -> ExpansionId {
        let count = self.expansions.len() as u32;
        let id = ExpansionId(NonZeroU32::MIN.saturating_add(count));
        self.expansions.push(Expansion {
            name: name.to_string(),
            use_span,
            parent,
            definition,
        });
        id
    }

    fn expand(&mut self, raw: Raw, floor: usize) {
        self.emit(raw, Role::MacroUse);
        let name = self.text(raw.tok).trim_start_matches('`').to_string();
        let Some(def) = self.macros.get(&name).cloned() else {
            self.diag(
                Code::MacroUndefined,
                raw,
                format!("undefined macro '{name}'"),
            );
            return;
        };
        if self.active_macro(&name) || self.chain(raw.exp).any(|e| e.name == name) {
            self.diag(
                Code::MacroRecursion,
                raw,
                format!("macro '{name}' expands to itself"),
            );
            return;
        }
        if self.expansion_depth() >= MAX_EXPANSION_DEPTH {
            self.diag(
                Code::MacroRecursion,
                raw,
                format!("macro expansion nested deeper than {MAX_EXPANSION_DEPTH} levels"),
            );
            return;
        }
        if self.expanded_tokens > self.token_budget() || self.generated_full {
            if !self.budget_reported {
                self.budget_reported = true;
                self.diag(
                    Code::MacroRecursion,
                    raw,
                    format!(
                        "macro expansion produced more than {} tokens; later macros are not expanded",
                        self.token_budget()
                    ),
                );
            }
            return;
        }
        let mut use_span = raw.tok.span;
        let mut args = Vec::new();
        if def.params.is_some() {
            match self.collect_args(raw, &name, floor) {
                Some((a, close)) => {
                    use_span = use_span.cover(close);
                    args = a;
                }
                None => return,
            }
        }
        let id = self.new_expansion(&name, use_span, raw.exp, def.definition);
        match self.substitute(&def, args, id, raw, &name) {
            Some(toks) => {
                self.expanded_tokens += toks.len().saturating_sub(self.copied);
                self.sources.push(Source::Tokens {
                    toks,
                    pos: 0,
                    macro_name: Some(name.into()),
                });
            }
            None if self.expansions.len() == id.index() + 1 => {
                self.expansions.pop();
            }
            None => {}
        }
    }

    fn collect_args(
        &mut self,
        raw: Raw,
        name: &str,
        floor: usize,
    ) -> Option<(Vec<Vec<Raw>>, Span)> {
        let mark = self.pending_lex.len();
        self.defer_lex += 1;
        let result = self.collect_args_inner(raw, name, floor);
        self.defer_lex -= 1;
        let conditional = result.as_ref().is_some_and(|(args, _)| {
            args.iter()
                .flatten()
                .any(|r| r.kind() == SyntaxKind::Directive)
        });
        if !conditional && self.defer_lex == 0 {
            self.release_from(mark);
        }
        result
    }

    fn collect_args_inner(
        &mut self,
        raw: Raw,
        name: &str,
        floor: usize,
    ) -> Option<(Vec<Vec<Raw>>, Span)> {
        let mut pending = Vec::new();
        loop {
            match self.next_raw(floor) {
                Some(r) if r.kind().is_trivia() => pending.push(r),
                Some(r) if r.kind() == SyntaxKind::LParen => {
                    for p in pending {
                        self.emit(p, Role::MacroUse);
                    }
                    self.emit(r, Role::MacroUse);
                    break;
                }
                Some(r) if r.kind() == SyntaxKind::AttrOpen => {
                    let (open, star) = split_pair(r, (SyntaxKind::LParen, SyntaxKind::Star));
                    self.pushback.push(star);
                    self.pushback.push(open);
                }
                other => {
                    for p in pending {
                        self.emit(p, Role::Trivia);
                    }
                    if let Some(r) = other {
                        self.pushback.push(r);
                    }
                    self.diag(
                        Code::MacroArgs,
                        raw,
                        format!("macro '{name}' needs an argument list"),
                    );
                    return None;
                }
            }
        }
        let mut args = vec![Vec::new()];
        let mut depth = 0usize;
        let mut attributes = 0usize;
        loop {
            let Some(mut r) = self.next_raw(floor) else {
                self.diag(
                    Code::MacroArgs,
                    raw,
                    format!("end of input inside the arguments of macro '{name}'"),
                );
                return None;
            };
            match r.kind() {
                SyntaxKind::AttrOpen => attributes += 1,
                SyntaxKind::AttrClose if attributes > 0 => attributes -= 1,
                SyntaxKind::AttrClose => {
                    let (star, close) = split_pair(r, (SyntaxKind::Star, SyntaxKind::RParen));
                    self.pushback.push(close);
                    r = star;
                }
                _ => {}
            }
            self.emit(r, Role::MacroUse);
            match r.kind() {
                SyntaxKind::RParen if depth == 0 => return Some((args, r.tok.span)),
                SyntaxKind::Comma if depth == 0 => {
                    args.push(Vec::new());
                    continue;
                }
                SyntaxKind::LParen
                | SyntaxKind::LBracket
                | SyntaxKind::LBrace
                | SyntaxKind::ApostropheBrace
                | SyntaxKind::AttrOpen => depth += 1,
                SyntaxKind::RParen
                | SyntaxKind::RBracket
                | SyntaxKind::RBrace
                | SyntaxKind::AttrClose => depth = depth.saturating_sub(1),
                _ => {}
            }
            if let Some(last) = args.last_mut() {
                last.push(r);
            }
        }
    }

    /// Expands the macros and directives in `toks` and returns the result.
    /// Expands the macros in `toks`. `within` names the macro whose body
    /// the tokens come from, so that a use of it inside is recursion.
    fn expand_list(&mut self, toks: Vec<Raw>, within: Option<&str>) -> Vec<Raw> {
        let needs = toks
            .iter()
            .any(|t| matches!(t.kind(), SyntaxKind::MacroUsage | SyntaxKind::Directive));
        if !needs {
            return toks;
        }
        let floor = self.sources.len();
        self.sources.push(Source::Tokens {
            toks,
            pos: 0,
            macro_name: within.map(Rc::from),
        });
        let saved = std::mem::take(&mut self.out);
        let saved_event = self.event_token.replace(saved.len());
        let saved_pushback = std::mem::take(&mut self.pushback);
        self.run(floor);
        self.pushback = saved_pushback;
        self.event_token = saved_event;
        let produced = std::mem::replace(&mut self.out, saved);
        produced
            .into_iter()
            .filter(|t| matches!(t.role, Role::Significant | Role::Trivia))
            .map(|t| Raw {
                tok: Token {
                    kind: t.kind,
                    span: t.span,
                },
                exp: t.expansion,
            })
            .collect()
    }

    fn generate(&mut self, text: &str, id: ExpansionId) -> Vec<Raw> {
        let used = self.db.file(self.generated).text().len();
        let budget = MAX_GENERATED_BYTES.max(self.input_bytes.saturating_mul(BUDGET_PER_BYTE));
        if used.saturating_add(text.len()) > budget {
            self.generated_full = true;
            let use_span = self.expansions.get(id.index()).map(|e| e.use_span);
            if let (false, Some(span)) = (self.budget_reported, use_span) {
                self.budget_reported = true;
                self.diags.push(Diagnostic::new(
                    Code::MacroRecursion,
                    span,
                    format!(
                        "macro expansion produced more than {budget} bytes of pasted or stringified text; later macros are not expanded"
                    ),
                ));
            }
            return Vec::new();
        }
        let span = self.db.append(self.generated, text);
        self.db.append(self.generated, "\n");
        let mut lexer = Lexer::new(self.generated, span.start as usize, span.end as usize);
        let mut toks = Vec::new();
        loop {
            let tok = lexer.next_token(self.db.file(self.generated).text(), self.version());
            if tok.kind == SyntaxKind::Eof {
                break;
            }
            toks.push(Raw { tok, exp: Some(id) });
        }
        // All of them point at the macro use, so one per code says it all.
        let use_span = self.expansions.get(id.index()).map(|e| e.use_span);
        let mut seen = Vec::new();
        for mut d in lexer.take_diagnostics() {
            if seen.contains(&d.code) {
                continue;
            }
            seen.push(d.code);
            if let Some(span) = use_span {
                d.span = span;
            }
            self.diags.push(d);
        }
        toks
    }

    fn substitute(
        &mut self,
        def: &MacroDef,
        mut args: Vec<Vec<Raw>>,
        id: ExpansionId,
        raw: Raw,
        name: &str,
    ) -> Option<Vec<Raw>> {
        let empty = Vec::new();
        let params = def.params.as_ref().unwrap_or(&empty);
        if params.is_empty() && args.len() == 1 && trim(&args[0]).is_empty() {
            args.clear();
        }
        if args.len() > params.len() {
            self.diag(
                Code::MacroArgs,
                raw,
                format!(
                    "macro '{name}' takes {} argument{}, {} given",
                    params.len(),
                    if params.len() == 1 { "" } else { "s" },
                    args.len()
                ),
            );
            return None;
        }
        let mut actual_raw = Vec::with_capacity(params.len());
        for (i, p) in params.iter().enumerate() {
            let given = args.get(i).map(|a| trim(a)).filter(|a| !a.is_empty());
            let toks = match (given, &p.default) {
                (Some(a), _) => a,
                (None, Some(d)) => d.iter().map(|t| Raw { tok: *t, exp: None }).collect(),
                (None, None) if i < args.len() => Vec::new(),
                (None, None) => {
                    self.diag(
                        Code::MacroArgs,
                        raw,
                        format!("missing argument '{}' of macro '{name}'", p.name),
                    );
                    return None;
                }
            };
            actual_raw.push(toks);
        }
        let mut cache: Vec<Option<Vec<Raw>>> = vec![None; params.len()];
        let param_of = |text: &str, kind: SyntaxKind| {
            if is_name(kind) {
                params.iter().position(|p| p.name == text)
            } else {
                None
            }
        };

        let body = &def.body;
        let mut copied = 0usize;
        let mut out = Pieces {
            out: Vec::new(),
            paste: false,
            chain: None,
            comment: None,
            id,
        };
        // `` `p`` with a parameter `p` names the macro that the argument names.
        let usage_of = |text: &str, kind: SyntaxKind| match kind {
            SyntaxKind::MacroUsage => text
                .strip_prefix('`')
                .and_then(|n| params.iter().position(|p| p.name == n)),
            _ => None,
        };
        let is_trivia = |i: Option<usize>| {
            i.and_then(|i| body.get(i))
                .is_none_or(|t| t.kind.is_trivia())
        };
        let mut i = 0;
        let mut item = 0;
        while i < body.len() {
            let t = body[i];
            let before = std::mem::replace(&mut item, out.out.len());
            match t.kind {
                // Next to a blank it joins nothing, as in other tools.
                SyntaxKind::MacroPaste if is_trivia(i.checked_sub(1)) || is_trivia(Some(i + 1)) => {
                }
                SyntaxKind::MacroQuote => {
                    let mut pieces = Vec::new();
                    let mut j = i + 1;
                    while j < body.len() && body[j].kind != SyntaxKind::MacroQuote {
                        let b = body[j];
                        j += 1;
                        match param_of(&self.text(b), b.kind) {
                            Some(p) => {
                                let toks = self.expanded(&actual_raw[p], &mut cache[p], id);
                                pieces.extend(toks);
                            }
                            None => pieces.push(Raw {
                                tok: b,
                                exp: Some(id),
                            }),
                        }
                    }
                    let pieces = self.expand_list(pieces, Some(name));
                    let text = self.stringify(&pieces);
                    let toks = self.generate(&text, id);
                    self.append(&mut out, toks);
                    i = j + 1;
                    continue;
                }
                SyntaxKind::MacroPaste => {
                    let start = before.max(out.comment.unwrap_or(0));
                    while out.out.len() > start
                        && out.out.last().is_some_and(|r| r.kind().is_trivia())
                    {
                        out.out.pop();
                    }
                    if out.chain.is_none() {
                        let last = match out.out.len() > start {
                            true => out.out.pop(),
                            false => None,
                        };
                        // A macro used before the paste gives its text.
                        let mut last: Vec<Raw> = match last {
                            Some(r) if self.is_macro(r) => self.expand_list(vec![r], Some(name)),
                            last => last.into_iter().collect(),
                        };
                        out.chain = Some(last.pop().map_or(String::new(), |r| self.text(r.tok)));
                        out.out.extend(last);
                    }
                    out.paste = true;
                }
                k if k.is_trivia() && out.paste => {}
                _ => {
                    let text = self.text(t);
                    match (param_of(&text, t.kind), usage_of(&text, t.kind)) {
                        (Some(p), _) => {
                            let toks = self.expanded(&actual_raw[p], &mut cache[p], id);
                            copied += toks.len();
                            self.append(&mut out, toks);
                        }
                        (None, Some(p)) => {
                            let mut toks = self.expanded(&actual_raw[p], &mut cache[p], id);
                            if let Some(first) = toks.first() {
                                let usage = format!("`{}", self.text(first.tok));
                                toks.splice(..1, self.generate(&usage, id));
                            }
                            self.append(&mut out, toks);
                        }
                        (None, None) => self.append(
                            &mut out,
                            vec![Raw {
                                tok: t,
                                exp: Some(id),
                            }],
                        ),
                    }
                }
            }
            i += 1;
        }
        self.finish_chain(&mut out);
        if let Some(at) = out.comment {
            let open = self.generate("/*", id);
            out.out.splice(at..at, open);
        }
        self.copied = copied;
        Some(out.out)
    }

    /// Whether `r` uses a macro that is defined and has no parameters.
    fn is_macro(&self, r: Raw) -> bool {
        let text = self.text(r.tok);
        let name = text.strip_prefix('`').unwrap_or_default();
        let def = self.macros.get(name);
        r.kind() == SyntaxKind::MacroUsage && def.is_some_and(|d| d.params.is_none())
    }

    /// A macro argument with its macros expanded, computed once per expansion.
    fn expanded(&mut self, raw: &[Raw], cache: &mut Option<Vec<Raw>>, id: ExpansionId) -> Vec<Raw> {
        if cache.is_none() {
            *cache = Some(self.expand_list(raw.to_vec(), None));
        }
        let n = cache.as_ref().map_or(0, Vec::len);
        if self.spend(n, id) {
            return Vec::new();
        }
        cache
            .as_ref()
            .map(|v| {
                v.iter()
                    .map(|r| Raw {
                        tok: r.tok,
                        exp: Some(r.exp.unwrap_or(id)),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Counts `n` tokens copied into the expansion `id` against the budget.
    /// Arguments are expanded before the macros that use them, so a check
    /// on entering a macro alone misses an argument used twice per level.
    fn spend(&mut self, n: usize, id: ExpansionId) -> bool {
        self.expanded_tokens = self.expanded_tokens.saturating_add(n);
        if self.expanded_tokens <= self.token_budget() {
            return false;
        }
        let use_span = self.expansions.get(id.index()).map(|e| e.use_span);
        if let (false, Some(span)) = (self.budget_reported, use_span) {
            self.budget_reported = true;
            self.diags.push(Diagnostic::new(
                Code::MacroRecursion,
                span,
                format!(
                    "macro expansion produced more than {} tokens; later macros are not expanded",
                    self.token_budget()
                ),
            ));
        }
        true
    }

    fn token_budget(&self) -> usize {
        MAX_EXPANDED_TOKENS.max(self.input_bytes.saturating_mul(BUDGET_PER_BYTE))
    }

    fn stringify(&self, pieces: &[Raw]) -> String {
        let mut s = String::from("\"");
        for r in pieces {
            match r.kind() {
                SyntaxKind::Whitespace => s.push_str(self.db.text(r.tok.span)),
                k if k.is_trivia() => s.push(' '),
                SyntaxKind::MacroEscapedQuote => s.push_str("\\\""),
                _ => s.push_str(self.db.text(r.tok.span)),
            }
        }
        s.push('"');
        s
    }

    /// Appends substituted tokens; after `` `` `` the first one extends the
    /// token being pasted, whose text is lexed once the chain ends.
    fn append(&mut self, out: &mut Pieces, toks: Vec<Raw>) {
        if !out.paste {
            self.finish_chain(out);
            out.out.extend(toks);
            return;
        }
        let toks = trim(&toks);
        out.paste = false;
        let Some(first) = toks.first().copied() else {
            return;
        };
        let text = self.text(first.tok);
        match &mut out.chain {
            Some(chain) => chain.push_str(&text),
            None => out.chain = Some(text),
        }
        if toks.len() > 1 {
            self.finish_chain(out);
            out.out.extend(toks[1..].iter().copied());
        }
    }

    fn finish_chain(&mut self, out: &mut Pieces) {
        let Some(chain) = out.chain.take().filter(|c| !c.is_empty()) else {
            return;
        };
        let text = match out.comment {
            None if chain == "/*" => {
                out.comment = Some(out.out.len());
                return;
            }
            Some(at) if chain.ends_with("*/") => {
                out.comment = None;
                let inside = out.out.split_off(at);
                let inside: String = inside.iter().map(|r| self.text(r.tok)).collect();
                format!("/*{inside}{chain}")
            }
            _ => chain,
        };
        let toks = self.generate(&text, out.id);
        out.out.extend(toks);
    }

    fn builtin(&mut self, raw: Raw, name: &str) {
        self.emit(raw, Role::MacroUse);
        let mut use_span = raw.tok.span;
        let mut exp = raw.exp;
        while let Some(e) = exp.and_then(|id| self.expansions.get(id.index())) {
            use_span = e.use_span;
            exp = e.parent;
        }
        let (file, line) = self
            .db
            .file(use_span.file)
            .reported_line(use_span.start as usize);
        let text = if name == "__FILE__" {
            format!("\"{file}\"")
        } else {
            line.to_string()
        };
        let id = self.new_expansion(name, raw.tok.span, raw.exp, None);
        let toks = self.generate(&text, id);
        self.sources.push(Source::Tokens {
            toks,
            pos: 0,
            macro_name: None,
        });
    }

    /// The macro of an `` `ifndef NAME`` that opens a file, if any.
    fn include_guard(&self, file: FileId) -> Option<String> {
        let text = self.db.file(file).text();
        let mut lexer = Lexer::new(file, 0, text.len());
        let mut significant = Vec::new();
        while significant.len() < 2 {
            let tok = lexer.next_token(text, self.version());
            match tok.kind {
                SyntaxKind::Eof => break,
                k if k.is_trivia() => {}
                _ => significant.push(tok),
            }
        }
        match significant.as_slice() {
            [d, n] if self.db.text(d.span) == "`ifndef" && is_name(n.kind) => {
                Some(self.db.text(n.span).to_string())
            }
            _ => None,
        }
    }

    fn current_file(&self) -> Option<FileId> {
        self.sources.iter().rev().find_map(|s| match s {
            Source::File { lexer } => Some(lexer.file()),
            Source::Tokens { .. } => None,
        })
    }

    fn include(&mut self, raw: Raw, _floor: usize) {
        let Some(t) = self.next_arg(Role::Directive) else {
            self.bad_directive(raw, "`include needs a file name");
            return;
        };
        let (name, system) = match t.kind() {
            SyntaxKind::StringLiteral => {
                self.emit(t, Role::Directive);
                (self.text(t.tok).trim_matches('"').to_string(), false)
            }
            SyntaxKind::Lt => {
                self.emit(t, Role::Directive);
                let mut name = String::new();
                loop {
                    match self.next_in_top() {
                        Some(r) if r.kind() == SyntaxKind::Gt => {
                            self.emit(r, Role::Directive);
                            break;
                        }
                        Some(r) if r.kind() != SyntaxKind::Newline => {
                            self.emit(r, Role::Directive);
                            name.push_str(self.db.text(r.tok.span));
                        }
                        other => {
                            if let Some(r) = other {
                                self.pushback.push(r);
                            }
                            self.bad_directive(raw, "unterminated `include <file name>");
                            return;
                        }
                    }
                }
                (name, true)
            }
            SyntaxKind::MacroUsage => {
                self.emit(t, Role::Directive);
                let mut toks = vec![t];
                while let Some(r) = self.next_in_top() {
                    if r.kind() == SyntaxKind::Newline {
                        self.pushback.push(r);
                        break;
                    }
                    self.emit(r, Role::Directive);
                    toks.push(r);
                }
                let expanded = self.expand_list(toks, None);
                let found = expanded
                    .iter()
                    .find(|r| !r.kind().is_trivia())
                    .filter(|r| r.kind() == SyntaxKind::StringLiteral)
                    .map(|r| self.text(r.tok).trim_matches('"').to_string());
                match found {
                    Some(n) => (n, false),
                    None => {
                        self.bad_directive(raw, "`include macro does not expand to a file name");
                        return;
                    }
                }
            }
            _ => {
                self.pushback.push(t);
                self.bad_directive(raw, "`include needs a file name");
                return;
            }
        };
        let mut dirs: Vec<PathBuf> = Vec::new();
        if !system {
            if let Some(dir) = self
                .current_file()
                .and_then(|f| self.db.file(f).path())
                .and_then(Path::parent)
            {
                dirs.push(dir.to_path_buf());
            }
        }
        let include_dirs = self.options.include_dirs.iter();
        dirs.extend(include_dirs.map(|d| std::path::absolute(d).unwrap_or_else(|_| d.clone())));
        let candidates: Vec<PathBuf> = if Path::new(&name).is_absolute() {
            vec![PathBuf::from(&name)]
        } else {
            dirs.iter().map(|d| d.join(&name)).collect()
        };
        let found = candidates.into_iter().find(|p| self.db.is_file(p));
        let Some(path) = found else {
            let searched: Vec<String> = dirs
                .iter()
                .map(|d| {
                    self.db
                        .display_path(&d.canonicalize().unwrap_or_else(|_| d.clone()))
                })
                .collect();
            self.diag(
                Code::IncludeNotFound,
                raw,
                format!(
                    "cannot find include file '{name}' (searched: {})",
                    if searched.is_empty() {
                        "no directories".to_string()
                    } else {
                        searched.join(", ")
                    }
                ),
            );
            return;
        };
        let id = match self.db.load(&path) {
            Ok(id) => id,
            Err(e) => {
                self.diag(
                    Code::IncludeNotFound,
                    raw,
                    format!("cannot read include file '{name}': {e}"),
                );
                return;
            }
        };
        let chain: Vec<FileId> = self
            .sources
            .iter()
            .filter_map(|s| match s {
                Source::File { lexer } => Some(lexer.file()),
                Source::Tokens { .. } => None,
            })
            .collect();
        if let Some(first) = chain.iter().position(|&f| f == id) {
            if self
                .include_guard(id)
                .is_some_and(|guard| self.macros.contains_key(&guard))
            {
                return;
            }
            let mut names: Vec<String> = chain[first..]
                .iter()
                .map(|&f| self.db.file(f).name().to_string())
                .collect();
            names.push(self.db.file(id).name().to_string());
            self.diag(
                Code::IncludeCycle,
                raw,
                format!("recursive `include of '{name}' ({})", names.join(" -> ")),
            );
            return;
        }
        if chain.len() >= MAX_INCLUDE_DEPTH {
            self.diag(
                Code::IncludeCycle,
                raw,
                format!("`include nested deeper than {MAX_INCLUDE_DEPTH} files"),
            );
            return;
        }
        self.event(raw, EventKind::Include(id));
        let end = self.db.file(id).text().len();
        self.input_bytes = self.input_bytes.saturating_add(end);
        self.sources.push(Source::File {
            lexer: Lexer::new(id, 0, end),
        });
    }

    fn time_value(&mut self, floor: usize) -> Option<TimeValue> {
        let t = self.next_value(floor)?;
        let (magnitude, unit) = match t.kind() {
            SyntaxKind::TimeLiteral => {
                self.emit(t, Role::Directive);
                let text = self.text(t.tok);
                let split = text.find(|c: char| c.is_ascii_alphabetic())?;
                let (num, unit) = text.split_at(split);
                (num.to_string(), unit.to_string())
            }
            SyntaxKind::IntLiteral => {
                self.emit(t, Role::Directive);
                let u = self.next_value(floor)?;
                let unit = self.text(u.tok);
                if u.kind() != SyntaxKind::Ident {
                    self.pushback.push(u);
                    return None;
                }
                self.emit(u, Role::Directive);
                (self.text(t.tok), unit)
            }
            _ => {
                self.pushback.push(t);
                return None;
            }
        };
        let magnitude: u32 = magnitude.parse().ok()?;
        if !matches!(magnitude, 1 | 10 | 100) {
            return None;
        }
        Some(TimeValue {
            magnitude,
            unit: TimeUnit::parse(&unit)?,
        })
    }

    fn timescale(&mut self, raw: Raw, floor: usize) {
        let unit = self.time_value(floor);
        let slash = unit.and_then(|_| {
            let s = self.next_value(floor)?;
            if s.kind() == SyntaxKind::Slash {
                self.emit(s, Role::Directive);
                Some(())
            } else {
                self.pushback.push(s);
                None
            }
        });
        let precision = slash.and_then(|_| self.time_value(floor));
        match (unit, precision) {
            (Some(unit), Some(precision)) if precision.exponent() <= unit.exponent() => {
                self.event(raw, EventKind::Timescale { unit, precision })
            }
            (Some(_), Some(_)) => {
                self.bad_directive(raw, "`timescale precision is coarser than its unit")
            }
            _ => self.bad_directive(
                raw,
                "malformed `timescale, expected a unit and a precision such as 1ns / 1ps",
            ),
        }
    }

    fn line(&mut self, raw: Raw) {
        let mut parts = Vec::new();
        for _ in 0..3 {
            match self.next_arg(Role::Directive) {
                Some(t)
                    if matches!(t.kind(), SyntaxKind::IntLiteral | SyntaxKind::StringLiteral) =>
                {
                    self.emit(t, Role::Directive);
                    parts.push(t);
                }
                other => {
                    if let Some(t) = other {
                        self.pushback.push(t);
                    }
                    break;
                }
            }
        }
        let parsed = match parts.as_slice() {
            [l, n, v]
                if l.kind() == SyntaxKind::IntLiteral
                    && n.kind() == SyntaxKind::StringLiteral
                    && v.kind() == SyntaxKind::IntLiteral =>
            {
                let line: Option<u32> = self.text(l.tok).replace('_', "").parse().ok();
                let level: Option<u8> = self.text(v.tok).parse().ok().filter(|v| *v <= 2);
                let name = self.text(n.tok).trim_matches('"').to_string();
                line.zip(level).map(|(line, level)| (line, name, level))
            }
            _ => None,
        };
        let Some((line, name, level)) = parsed else {
            self.bad_directive(
                raw,
                "malformed `line, expected `line <number> \"<file>\" <level>",
            );
            return;
        };
        if raw.exp.is_none() {
            let here = self.db.line_col(raw.tok.span).line;
            self.db
                .add_line_remap(raw.tok.span.file, here + 1, line, Some(name.clone()));
        }
        self.event(raw, EventKind::Line { line, name, level });
    }

    fn pragma(&mut self, raw: Raw) {
        let Some(t) = self.directive_name(raw, "`pragma needs a pragma name") else {
            self.finish_line(Role::Directive);
            return;
        };
        let name = self.text(t.tok);
        if !matches!(name.as_str(), "protect" | "reset" | "resetall") {
            self.diag(
                Code::PragmaUnknown,
                t,
                format!("unknown pragma '{name}' ignored"),
            );
        }
        self.event(raw, EventKind::Pragma(name));
        self.finish_line(Role::Directive);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str, defines: &[(&str, Option<&str>)]) -> (SourceDb, Preprocessed) {
        let mut db = SourceDb::new();
        let main = db.add("main.sv", src);
        let options = Options {
            defines: defines
                .iter()
                .map(|(n, v)| Define {
                    name: n.to_string(),
                    value: v.map(str::to_string),
                })
                .collect(),
            ..Options::default()
        };
        let pp = preprocess(&mut db, main, &options);
        (db, pp)
    }

    fn expand(src: &str) -> String {
        let (db, pp) = run(src, &[]);
        assert!(pp.diagnostics.is_empty(), "{:?}", pp.diagnostics);
        assert_eq!(pp.original_text(&db, pp.main), src);
        pp.expanded_text(&db).trim_end().to_string()
    }

    fn codes(src: &str) -> Vec<&'static str> {
        run(src, &[])
            .1
            .diagnostics
            .iter()
            .map(|d| d.code.as_str())
            .collect()
    }

    #[test]
    fn object_and_function_macros() {
        assert_eq!(expand("`define W 8\nlogic [`W-1:0] a;"), "logic [8-1:0] a;");
        assert_eq!(
            expand("`define MAX(a, b) ((a) > (b) ? (a) : (b))\nx = `MAX(1, f(2,3));"),
            "x = ((1) > (f(2,3)) ? (1) : (f(2,3)));"
        );
        assert_eq!(
            expand("`define R(n, w = 1) logic [w-1:0] n;\n`R(q)\n`R(d, 16)"),
            "logic [1-1:0] q;\nlogic [16-1:0] d;"
        );
    }

    #[test]
    fn nested_and_argument_macros() {
        assert_eq!(
            expand("`define W 8\n`define V(n) logic [n-1:0]\n`define P(t, a) t a;\n`P(`V(`W), x)"),
            "logic [8-1:0] x;"
        );
        assert_eq!(expand("`define F(x) (x)\n`F(`F(1))"), "((1))");
    }

    #[test]
    fn paste_and_stringify() {
        assert_eq!(
            expand("`define S(p, n) p``_``n\n`define Q(x) `\"x says `\\`\"hi`\\`\"`\"\n`S(d, 0) `Q(bob)"),
            "d_0 \"bob says \\\"hi\\\"\""
        );
    }

    #[test]
    fn conditionals() {
        let src = "`define A\n`ifdef (A && !B)\nyes1\n`elsif A\nno\n`else\nno\n`endif\n`ifndef (A -> B)\nyes2\n`endif";
        assert_eq!(expand(src), "yes1\nyes2");
    }

    #[test]
    fn errors() {
        assert_eq!(codes("`FOO"), vec!["E-MACRO-UNDEFINED"]);
        assert_eq!(codes("`define L `L\n`L"), vec!["E-MACRO-RECURSION"]);
        assert_eq!(codes("`define F(a) a\n`F(1, 2)"), vec!["E-MACRO-ARGS"]);
        assert_eq!(codes("`define F(a) a\n`F(1"), vec!["E-MACRO-ARGS"]);
        assert_eq!(codes("`endif"), vec!["E-STRAY-DIRECTIVE"]);
        assert_eq!(codes("`ifdef X\n"), vec!["E-UNTERMINATED-CONDITIONAL"]);
        assert_eq!(
            codes("`define A 1\n`define A 2\n"),
            vec!["W-MACRO-REDEFINED"]
        );
        assert!(codes("`define A 1\n`define A 1\n").is_empty());
        assert_eq!(codes("`include \"nope.svh\""), vec!["E-INCLUDE-NOT-FOUND"]);
        assert_eq!(codes("`timescale 3ns/1ps"), vec!["E-BAD-DIRECTIVE"]);
        assert!(codes("`ifdef NO\n ) `BAD \"x\n`endif").is_empty());
    }

    #[test]
    fn command_line_defines() {
        let (db, pp) = run("`ifndef W\n`define W 8\n`endif\nw=`W", &[("W", Some("16"))]);
        assert!(pp.diagnostics.is_empty());
        assert_eq!(pp.expanded_text(&db), "w=16\n");
    }

    #[test]
    fn events_are_recorded() {
        let (_, pp) = run(
            "`timescale 1ns/1ps\n`default_nettype none\nmodule m; endmodule\n`resetall\n",
            &[],
        );
        let kinds: Vec<_> = pp.events.iter().map(|e| &e.kind).collect();
        assert!(matches!(kinds[0], EventKind::Timescale { .. }));
        assert_eq!(kinds[1], &EventKind::DefaultNettype("none".into()));
        assert_eq!(kinds[2], &EventKind::ResetAll);
    }

    #[test]
    fn deep_conditions_are_rejected_not_overflowed() {
        let deep = format!("`ifdef {}A{}\n`endif\n", "(".repeat(5000), ")".repeat(5000));
        assert_eq!(codes(&deep), vec!["E-BAD-DIRECTIVE"]);
        let bangs = format!("`ifdef ({}A)\n`endif\n", "!".repeat(5000));
        assert_eq!(codes(&bangs), vec!["E-BAD-DIRECTIVE"]);
    }

    #[test]
    fn long_paste_chain_is_linear() {
        let body = vec!["a"; 20_000].join("``");
        let src = format!("`define P {body}\n`P");
        let (db, pp) = run(&src, &[]);
        assert!(pp.diagnostics.is_empty());
        assert_eq!(pp.expanded_text(&db).trim_end().len(), 20_000);
    }

    #[test]
    fn expansion_bomb_hits_the_budget() {
        let mut src = String::from("`define A0 x\n");
        for i in 1..=30 {
            src.push_str(&format!("`define A{i} `A{} `A{}\n", i - 1, i - 1));
        }
        src.push_str("`A30\n");
        let (_, pp) = run(&src, &[]);
        assert_eq!(pp.diagnostics.len(), 1);
        assert_eq!(pp.diagnostics[0].code.as_str(), "E-MACRO-RECURSION");
    }

    #[test]
    fn huge_line_number_saturates() {
        let (db, pp) = run("`line 4294967295 \"x\" 0\n\n`__LINE__", &[]);
        assert!(pp.diagnostics.is_empty());
        assert_eq!(pp.expanded_text(&db), "4294967295\n");
    }

    #[test]
    fn paste_and_stringify_expand_arguments() {
        assert_eq!(
            expand("`define W 8\n`define CAT(a, b) a``b\n`CAT(`CAT(x, y), z) `CAT(n_, `W)"),
            "xyz n_8"
        );
        assert_eq!(expand("`define W 8\n`define S `\"`W`\"\n`S"), "\"8\"");
    }

    #[test]
    fn errors_in_inactive_macro_arguments_are_dropped() {
        let src = "`define F(a) a\n`F(\n`ifdef UNDEF\n4'b2 \"x\n`endif\n)";
        assert!(codes(src).is_empty());
        assert_eq!(codes("`define F(a) a\n`F(4'b2)"), vec!["E-BAD-DIGIT"]);
    }

    #[test]
    fn branch_directives_take_the_enclosing_role() {
        let (_, pp) = run("`ifdef A\na\n`elsif B\nb\n`else\nz\n`endif\n", &[]);
        let role_of = |name: &str| {
            pp.tokens
                .iter()
                .find(|t| t.kind == SyntaxKind::Directive && t.span.len() == name.len() + 1)
                .map(|t| t.role)
        };
        assert_eq!(role_of("elsif"), Some(Role::Directive));
        assert_eq!(role_of("else"), Some(Role::Directive));
    }

    #[test]
    fn guarded_mutual_includes_are_not_cycles() {
        let dir = std::env::temp_dir().join(format!("verilox-pp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("a.vh"),
            "`ifndef A_VH\n`define A_VH\n`include \"b.vh\"\n`endif\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("b.vh"),
            "`ifndef B_VH\n`define B_VH\n`include \"a.vh\"\n`endif\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("m.v"),
            "`define home(f) `\"f.vh`\"\n`include `home(a)\nmodule m; endmodule\n",
        )
        .unwrap();
        let mut db = SourceDb::new();
        let main = db.load(&dir.join("m.v")).unwrap();
        let pp = preprocess(&mut db, main, &Options::default());
        std::fs::remove_dir_all(&dir).ok();
        assert!(pp.diagnostics.is_empty(), "{:?}", pp.diagnostics);
        assert_eq!(pp.expanded_text(&db), "module m; endmodule\n");
    }

    #[test]
    fn absolute_include_needs_no_search_directory() {
        let dir = std::env::temp_dir().join(format!("verilox-abs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("w.vh");
        std::fs::write(&path, "wire w;\n").unwrap();
        let name = path.display().to_string().replace('\\', "/");
        let (db, pp) = run(&format!("`include \"{name}\"\nx\n"), &[]);
        std::fs::remove_dir_all(&dir).ok();
        assert!(pp.diagnostics.is_empty(), "{:?}", pp.diagnostics);
        assert_eq!(pp.expanded_text(&db), "wire w;\nx\n");
    }

    #[test]
    fn guarded_header_is_read_once() {
        let dir = std::env::temp_dir().join(format!("verilox-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("g.vh");
        let header = "`ifndef G\n`define G\nwire w; // w\n  `endif x\n";
        std::fs::write(&path, header).unwrap();
        let name = path.display().to_string().replace('\\', "/");
        let mut db = SourceDb::new();
        let files = ["a", "b", "c"].map(|f| db.add(f, format!("`include \"{name}\"\n")));
        let pps = preprocess_all(&mut db, &files, &Options::default());
        std::fs::remove_dir_all(&dir).ok();
        let file = db.load(&path).unwrap();
        let count = |pp: &Preprocessed| pp.tokens.iter().filter(|t| t.span.file == file).count();
        for pp in &pps {
            assert!(pp.diagnostics.is_empty(), "{:?}", pp.diagnostics);
            assert_eq!(pp.original_text(&db, file), header);
        }
        assert_eq!(count(&pps[0]), count(&pps[1]));
        assert!(count(&pps[2]) < count(&pps[1]));
        let texts = pps.iter().map(|pp| pp.expanded_text(&db));
        assert_eq!(texts.collect::<Vec<_>>(), ["wire w;\n  x\n", "x\n", "x\n"]);
    }

    #[test]
    fn line_and_file_builtins() {
        let (db, pp) = run(
            "a\nb `__LINE__ `__FILE__\n`line 100 \"o.v\" 0\nc `__LINE__",
            &[],
        );
        assert!(pp.diagnostics.is_empty(), "{:?}", pp.diagnostics);
        assert_eq!(pp.expanded_text(&db), "a\nb 2 \"main.sv\"\nc 100\n");
    }
}
