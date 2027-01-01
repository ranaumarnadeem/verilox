// SPDX-License-Identifier: Apache-2.0
use crate::elab_emit::ident;
use verilox_hir::internal as ast;
use verilox_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

/// Replaces references while printing, for elaborated output.
pub(crate) trait Rename {
    /// Text for an identifier reference (a `NameExpr`, or a member or
    /// select chain that names one object), or `None` to print it as
    /// written.
    fn reference(&self, e: &SyntaxNode) -> Option<String>;
    /// Text for a `Name` node that declares something, or `None` to keep
    /// it.
    fn declared(&self, name: &SyntaxNode) -> Option<String>;
    /// Port and value of an implicit connection `.name`, unless the value
    /// is `name`.
    fn connection(&self, arg: &SyntaxNode) -> Option<(String, String)>;
    /// The value of an input that the argument `arg` leaves open, when a
    /// directive gives it one.
    fn open(&self, arg: &SyntaxNode) -> Option<&'static str>;
    /// The connections of a `.*` whose signal is not named like the port.
    fn wildcard(&self, arg: &SyntaxNode) -> Vec<(String, String)>;
    /// Whether these are all its connections, with an empty text for an open
    /// one.
    fn lists_all(&self) -> bool;
}

/// One output token with what the layout needs to know about it.
#[derive(Clone, Debug)]
pub(crate) struct Tok {
    pub text: String,
    pub kind: SyntaxKind,
    pub parent: SyntaxKind,
    pub glue_prev: bool,
    pub glue_next: bool,
}

/// Binding power of a binary operator (LRM Table 11-2); higher binds
/// tighter.
pub(crate) fn precedence(op: SyntaxKind) -> u8 {
    use SyntaxKind::*;
    match op {
        Arrow | DoubleArrow => 2,
        AmpAmpAmp => PREDICATE,
        PipePipe => 5,
        AmpAmp => 7,
        Pipe => 9,
        Caret | TildeCaret | CaretTilde => 11,
        Amp => 13,
        EqEq | BangEq | EqEqEq | BangEqEq | EqEqQuestion | BangEqQuestion => 15,
        Lt | Le | Gt | Ge | KwInside | KwDist => 17,
        Shl | Shr | AShl | AShr => 19,
        Plus | Minus => 21,
        Star | Slash | Percent => 23,
        StarStar => 25,
        _ => 30,
    }
}

const CONDITIONAL: u8 = 4;
/// `matches` and `&&&`: bare as a condition, bound looser than operators.
const PREDICATE: u8 = 5;
const UNARY: u8 = 27;
const PRIMARY: u8 = 28;

/// Walks syntax nodes and produces output tokens: trivia dropped,
/// parentheses only where precedence needs them.
pub(crate) struct Printer<'r> {
    pub toks: Vec<Tok>,
    pub rename: Option<&'r dyn Rename>,
}

impl<'r> Printer<'r> {
    pub fn new(rename: Option<&'r dyn Rename>) -> Printer<'r> {
        Printer {
            toks: Vec::new(),
            rename,
        }
    }

    pub fn push(&mut self, text: impl Into<String>, kind: SyntaxKind, parent: SyntaxKind) {
        use SyntaxKind::*;
        let text = text.into();
        let mut glue_prev = matches!(kind, RParen | RBracket | RBrace | Comma | Semi | ColonColon);
        let mut glue_next = matches!(
            kind,
            LParen
                | LBracket
                | LBrace
                | ApostropheBrace
                | ColonColon
                | Hash
                | At
                | Apostrophe
                | Dot
        );
        match (kind, parent) {
            (LParen, NamedArg | TfPortList | CastExpr) => glue_prev = true,
            (LParen, ArgList) => {
                glue_prev = self.toks.last().is_some_and(|t| {
                    matches!(
                        t.parent,
                        NameExpr | ScopedName | SystemCallExpr | MemberExpr
                    )
                });
            }
            (LBracket, SelectExpr) => glue_prev = true,
            (LBrace, StructType) => glue_next = false,
            (RBrace, StructType) => glue_prev = false,
            (Dot, MemberExpr) => glue_prev = true,
            (Apostrophe, _) => glue_prev = true,
            (Colon | PlusColon | MinusColon, PackedDim | UnpackedDim | SelectExpr) => {
                glue_prev = true;
                glue_next = true;
            }
            (Colon, CaseItem | CaseGenerateItem | PatternItem) => glue_prev = true,
            _ => {}
        }
        if parent == LiteralExpr {
            // `4'd5` is one literal, `#1 4'd5` has two.
            let before = self.toks.last().filter(|t| t.parent == LiteralExpr);
            glue_prev |= matches!(
                (before.map(|t| t.kind), kind),
                (Some(IntLiteral), IntegerBase) | (Some(IntegerBase), BasedDigits)
            );
        }
        if parent == UdpEntry && kind != RParen {
            // An edge such as (01) is one symbol.
            glue_next = kind == LParen
                || self
                    .toks
                    .last()
                    .is_some_and(|t| t.kind == LParen && t.parent == UdpEntry);
        }
        self.toks.push(Tok {
            text,
            kind,
            parent,
            glue_prev,
            glue_next,
        });
    }

    fn token(&mut self, t: &SyntaxToken, parent: SyntaxKind) {
        let k = t.kind();
        if k.is_trivia() || matches!(k, SyntaxKind::Unknown | SyntaxKind::Eof) {
            return;
        }
        // The value of a primitive's `initial` is not an expression node.
        let parent = match (k, parent) {
            (
                SyntaxKind::IntLiteral | SyntaxKind::IntegerBase | SyntaxKind::BasedDigits,
                SyntaxKind::UdpInitial | SyntaxKind::UdpPortList,
            ) => SyntaxKind::LiteralExpr,
            _ => parent,
        };
        // A name of older Verilog can be a keyword now.
        match k {
            SyntaxKind::Ident => self.ident(ident(t.text()), parent),
            _ => self.push(t.text(), k, parent),
        }
    }

    fn mark_unary(&mut self) {
        if let Some(t) = self.toks.last_mut() {
            t.glue_next = true;
        }
    }

    /// Prints any node: expressions through [`Printer::expr`], everything
    /// else token by token.
    pub fn node(&mut self, n: &SyntaxNode) {
        if ast::is_expr(n.kind()) {
            self.expr(n, 0);
            return;
        }
        if self.rename.is_some_and(|r| self.renamed(n, r)) {
            return;
        }
        self.children(n);
    }

    fn children(&mut self, n: &SyntaxNode) {
        let k = n.kind();
        for el in n.children_with_tokens() {
            match el {
                rowan::NodeOrToken::Token(t) => self.token(&t, k),
                rowan::NodeOrToken::Node(c) => match c.kind() {
                    SyntaxKind::Name => self.name(&c),
                    SyntaxKind::DelayControl if is_before_base(&c) => self.closed_delay(&c),
                    _ => self.node(&c),
                },
            }
        }
    }

    /// A delay such as `#1` in parentheses, as `#1 'd5` can be read as one
    /// with the value `1'd5`.
    fn closed_delay(&mut self, n: &SyntaxNode) {
        self.push("#", SyntaxKind::Hash, SyntaxKind::DelayControl);
        self.push("(", SyntaxKind::LParen, SyntaxKind::DelayControl);
        n.children().for_each(|c| self.node(&c));
        self.push(")", SyntaxKind::RParen, SyntaxKind::DelayControl);
    }

    fn name(&mut self, n: &SyntaxNode) {
        match self.rename.and_then(|r| r.declared(n)) {
            Some(text) => self.ident(text, SyntaxKind::Name),
            None => self.children(n),
        }
    }

    pub(crate) fn ident(&mut self, text: String, parent: SyntaxKind) {
        let kind = if text.contains('\\') {
            SyntaxKind::EscapedIdent
        } else {
            SyntaxKind::Ident
        };
        self.push(text, kind, parent);
    }

    fn named_arg(&mut self, port: String, value: String) {
        self.push(".", SyntaxKind::Dot, SyntaxKind::NamedArg);
        self.ident(port, SyntaxKind::Name);
        self.push("(", SyntaxKind::LParen, SyntaxKind::NamedArg);
        self.ident(value, SyntaxKind::NameExpr);
        self.push(")", SyntaxKind::RParen, SyntaxKind::NamedArg);
    }

    /// Prints a node whose names have to change; false when it has none.
    fn renamed(&mut self, n: &SyntaxNode, r: &dyn Rename) -> bool {
        match n.kind() {
            SyntaxKind::TypeName => match r.reference(n) {
                Some(text) => self.ident(text, SyntaxKind::TypeName),
                None => return false,
            },
            SyntaxKind::EndLabel => {
                let name = n.parent().and_then(|p| ast::child(&p, SyntaxKind::Name));
                let Some(text) = name.and_then(|name| r.declared(&name)) else {
                    return false;
                };
                self.push(":", SyntaxKind::Colon, SyntaxKind::EndLabel);
                self.ident(text, SyntaxKind::EndLabel);
            }
            SyntaxKind::NamedArg if !ast::has_token(n, SyntaxKind::LParen) => {
                let Some((port, value)) = r.connection(n) else {
                    return false;
                };
                self.named_arg(port, value);
            }
            SyntaxKind::NamedArg | SyntaxKind::OrderedArg if !ast::has_expr(n) => {
                let Some(value) = r.open(n) else {
                    return false;
                };
                let port = ast::name_of(n);
                if let Some(port) = &port {
                    self.push(".", SyntaxKind::Dot, SyntaxKind::NamedArg);
                    self.ident(ident(port), SyntaxKind::Name);
                    self.push("(", SyntaxKind::LParen, SyntaxKind::NamedArg);
                }
                self.push(value, SyntaxKind::UnbasedUnsized, SyntaxKind::LiteralExpr);
                if port.is_some() {
                    self.push(")", SyntaxKind::RParen, SyntaxKind::NamedArg);
                }
            }
            SyntaxKind::WildcardArg => {
                let listed = r.wildcard(n);
                let whole = r.lists_all() && !listed.is_empty();
                let last = listed.len();
                for (k, (port, value)) in (1..).zip(listed) {
                    self.named_arg(port, value);
                    if !whole || k < last {
                        self.push(",", SyntaxKind::Comma, SyntaxKind::ArgList);
                    }
                }
                return whole;
            }
            _ => return false,
        }
        true
    }

    fn open(&mut self, wrap: bool, parent: SyntaxKind) {
        if wrap {
            self.push("(", SyntaxKind::LParen, parent);
        }
    }

    fn close(&mut self, wrap: bool, parent: SyntaxKind) {
        if wrap {
            self.push(")", SyntaxKind::RParen, parent);
        }
    }

    /// Prints an expression whose context needs binding power `ctx`;
    /// parentheses are added when the expression binds more loosely.
    pub fn expr(&mut self, e: &SyntaxNode, ctx: u8) {
        use SyntaxKind::*;
        if let Some(text) = self.rename.and_then(|r| r.reference(e)) {
            let kind = if text.contains('\\') {
                EscapedIdent
            } else if text.starts_with('-') && ctx > UNARY {
                self.open(true, ParenExpr);
                self.push(text, IntLiteral, LiteralExpr);
                self.close(true, ParenExpr);
                return;
            } else {
                Ident
            };
            self.push(text, kind, NameExpr);
            return;
        }
        let sub: Vec<SyntaxNode> = ast::exprs(e).collect();
        match e.kind() {
            ParenExpr => match sub.first() {
                Some(inner) if !matches!(inner.kind(), MinTypMaxExpr | AssignExpr | IncDecExpr) => {
                    self.expr(inner, ctx)
                }
                _ => self.children(e),
            },
            BinaryExpr => {
                let Some(op) = ast::operator(e) else {
                    return self.children(e);
                };
                let p = precedence(op);
                let right = matches!(op, Arrow | DoubleArrow);
                let wrap = p < ctx;
                self.open(wrap, BinaryExpr);
                let mut first = true;
                for el in e.children_with_tokens() {
                    match el {
                        rowan::NodeOrToken::Token(t) => self.token(&t, BinaryExpr),
                        rowan::NodeOrToken::Node(c) if ast::is_expr(c.kind()) => {
                            let c_ctx = match (first, right) {
                                _ if op == AmpAmpAmp => p,
                                // Some readers bind `?:` more loosely than
                                // `->`, against LRM Table 11-2.
                                _ if right && is_conditional(&c) => CONDITIONAL + 1,
                                (true, false) | (false, true) => p,
                                _ => p + 1,
                            };
                            first = false;
                            self.expr(&c, c_ctx);
                        }
                        rowan::NodeOrToken::Node(c) => self.node(&c),
                    }
                }
                self.close(wrap, BinaryExpr);
            }
            ConditionalExpr => {
                let wrap = CONDITIONAL < ctx;
                self.open(wrap, ConditionalExpr);
                let mut index = 0;
                for el in e.children_with_tokens() {
                    match el {
                        rowan::NodeOrToken::Token(t) => self.token(&t, ConditionalExpr),
                        rowan::NodeOrToken::Node(c) if ast::is_expr(c.kind()) => {
                            let c_ctx = match index {
                                0 => CONDITIONAL + 1,
                                1 => 0,
                                _ => CONDITIONAL,
                            };
                            index += 1;
                            self.expr(&c, c_ctx);
                        }
                        rowan::NodeOrToken::Node(c) => self.node(&c),
                    }
                }
                self.close(wrap, ConditionalExpr);
            }
            UnaryExpr => {
                let wrap = UNARY < ctx;
                self.open(wrap, UnaryExpr);
                for el in e.children_with_tokens() {
                    match el {
                        rowan::NodeOrToken::Token(t) => {
                            self.token(&t, UnaryExpr);
                            if !t.kind().is_trivia() {
                                self.mark_unary();
                            }
                        }
                        // LRM A.8.3: the operand of a unary operator is a primary.
                        rowan::NodeOrToken::Node(c) if ast::is_expr(c.kind()) => {
                            self.expr(&c, PRIMARY)
                        }
                        rowan::NodeOrToken::Node(c) => self.node(&c),
                    }
                }
                self.close(wrap, UnaryExpr);
            }
            IncDecExpr => {
                let prefix = e
                    .children_with_tokens()
                    .find(|el| !el.kind().is_trivia())
                    .is_some_and(|el| el.as_token().is_some());
                for el in e.children_with_tokens() {
                    match el {
                        rowan::NodeOrToken::Token(t) => {
                            if t.kind().is_trivia() {
                                continue;
                            }
                            self.token(&t, IncDecExpr);
                            if let Some(last) = self.toks.last_mut() {
                                if prefix {
                                    last.glue_next = true;
                                } else {
                                    last.glue_prev = true;
                                }
                            }
                        }
                        rowan::NodeOrToken::Node(c) => self.expr(&c, UNARY),
                    }
                }
            }
            InsideExpr => {
                let p = precedence(KwInside);
                let wrap = p < ctx;
                self.open(wrap, InsideExpr);
                let mut first = true;
                for el in e.children_with_tokens() {
                    match el {
                        rowan::NodeOrToken::Token(t) => self.token(&t, InsideExpr),
                        rowan::NodeOrToken::Node(c) if ast::is_expr(c.kind()) => {
                            self.expr(&c, if first { p } else { 0 });
                            first = false;
                        }
                        rowan::NodeOrToken::Node(c) => self.node(&c),
                    }
                }
                self.close(wrap, InsideExpr);
            }
            // A cast to a type has no expression before the apostrophe.
            SelectExpr | MemberExpr | CallExpr | CastExpr | MatchesExpr => {
                let wrap = e.kind() == MatchesExpr && PREDICATE < ctx;
                self.open(wrap, MatchesExpr);
                let mut first = true;
                for el in e.children_with_tokens() {
                    match el {
                        rowan::NodeOrToken::Token(t) => {
                            first &= t.kind().is_trivia();
                            self.token(&t, e.kind());
                        }
                        rowan::NodeOrToken::Node(c) if ast::is_expr(c.kind()) => {
                            let start = self.toks.len();
                            self.expr(&c, if first { PRIMARY } else { 0 });
                            first = false;
                            if let Some(t) = self.toks.get_mut(start) {
                                t.glue_prev |= t.kind == ApostropheBrace;
                            }
                        }
                        rowan::NodeOrToken::Node(c) if c.kind() == Name => self.name(&c),
                        rowan::NodeOrToken::Node(c) => self.node(&c),
                    }
                }
                self.close(wrap, MatchesExpr);
            }
            TaggedExpr => {
                let wrap = UNARY < ctx;
                self.open(wrap, TaggedExpr);
                for el in e.children_with_tokens() {
                    match el {
                        rowan::NodeOrToken::Token(t) => self.token(&t, TaggedExpr),
                        rowan::NodeOrToken::Node(c) if ast::is_expr(c.kind()) => {
                            self.expr(&c, PRIMARY)
                        }
                        rowan::NodeOrToken::Node(c) => self.node(&c),
                    }
                }
                self.close(wrap, TaggedExpr);
            }
            _ => {
                let k = e.kind();
                for el in e.children_with_tokens() {
                    match el {
                        rowan::NodeOrToken::Token(t) => self.token(&t, k),
                        rowan::NodeOrToken::Node(c) if ast::is_expr(c.kind()) => self.expr(&c, 0),
                        rowan::NodeOrToken::Node(c) if c.kind() == Name => self.name(&c),
                        rowan::NodeOrToken::Node(c) => self.node(&c),
                    }
                }
            }
        }
    }
}

fn is_conditional(e: &SyntaxNode) -> bool {
    let inner = std::iter::successors(Some(e.clone()), |e| match e.kind() {
        SyntaxKind::ParenExpr => ast::first_expr(e),
        _ => None,
    });
    inner
        .last()
        .is_some_and(|e| e.kind() == SyntaxKind::ConditionalExpr)
}

fn is_closer(k: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(
        k,
        KwEnd
            | KwEndcase
            | KwEndmodule
            | KwEndfunction
            | KwEndtask
            | KwEndgenerate
            | KwJoin
            | KwJoinAny
            | KwJoinNone
            | KwEndinterface
            | KwEndpackage
            | KwEndprimitive
            | KwEndspecify
            | KwEndtable
            | KwEndconfig
    )
}

fn is_opener(k: SyntaxKind) -> bool {
    use SyntaxKind::*;
    matches!(k, KwBegin | KwFork | KwGenerate | KwSpecify | KwTable)
}

fn operator_char(c: char) -> bool {
    "+-*/%&|^~!<>=?:".contains(c)
}

/// Whether the delay `n` ends in a number that a base follows.
fn is_before_base(n: &SyntaxNode) -> bool {
    let Some(last) = n
        .last_token()
        .filter(|t| t.kind() == SyntaxKind::IntLiteral)
    else {
        return false;
    };
    let mut after = std::iter::successors(last.next_token(), |t| t.next_token());
    let next = after.find(|t| !t.kind().is_trivia());
    next.is_some_and(|t| t.kind() == SyntaxKind::IntegerBase)
}

/// Lays tokens out: single spaces, a line per statement or declaration,
/// two-space indentation inside blocks.
pub(crate) fn layout(toks: &[Tok]) -> String {
    layout_at(toks, 0)
}

/// [`layout`] for text inside `indent` blocks.
pub(crate) fn layout_at(toks: &[Tok], mut indent: usize) -> String {
    use SyntaxKind::*;
    let mut out = String::new();
    // Deeper lines would make the text of a long chain quadratic.
    const MAX_INDENT: usize = 64;
    let mut at_start = true;
    let mut parens: i32 = 0;
    let mut braces: i32 = 0;
    let mut pending_case = false;
    let mut header = false;
    let mut label: Option<SyntaxKind> = None;
    let newline = |out: &mut String, at_start: &mut bool| {
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('\n');
        *at_start = true;
    };
    for (i, t) in toks.iter().enumerate() {
        let next = toks.get(i + 1);
        let prev = if i > 0 { toks.get(i - 1) } else { None };
        if is_closer(t.kind) {
            if !at_start {
                newline(&mut out, &mut at_start);
            }
            indent = indent.saturating_sub(1);
        }
        if at_start {
            out.push_str(&"  ".repeat(indent.min(MAX_INDENT)));
            at_start = false;
        } else if let Some(p) = prev {
            let merge = p.text.chars().last().is_some_and(operator_char)
                && t.text.chars().next().is_some_and(operator_char);
            let escaped = p.kind == EscapedIdent;
            // An edge such as (??) is one symbol.
            let merge = merge && !(p.parent == UdpEntry && p.glue_next);
            if escaped || merge || !(p.glue_next || t.glue_prev) {
                out.push(' ');
            }
        }
        out.push_str(&t.text);
        match t.kind {
            LBrace | ApostropheBrace => braces += 1,
            RBrace => braces -= 1,
            LParen => parens += 1,
            RParen => {
                parens -= 1;
                if parens == 0 && pending_case {
                    if next.is_some_and(|n| n.kind == KwInside) {
                        continue;
                    }
                    pending_case = false;
                    newline(&mut out, &mut at_start);
                    indent += 1;
                }
            }
            KwInside if pending_case && parens == 0 => {
                pending_case = false;
                newline(&mut out, &mut at_start);
                indent += 1;
            }
            KwCase | KwCasez | KwCasex | KwRandcase => pending_case = true,
            KwModule | KwMacromodule | KwInterface | KwPackage | KwFunction | KwTask
            | KwPrimitive => header = true,
            Semi if parens == 0 && braces <= 0 => {
                newline(&mut out, &mut at_start);
                if header {
                    header = false;
                    indent += 1;
                }
            }
            _ if is_opener(t.kind) => {
                if next.is_some_and(|n| n.kind == Colon) {
                    label = Some(t.kind);
                } else {
                    newline(&mut out, &mut at_start);
                    indent += 1;
                }
            }
            _ if is_closer(t.kind) => {
                if next.is_some_and(|n| n.kind == Colon) {
                    label = Some(t.kind);
                    continue;
                }
                if next.is_some_and(|n| n.kind == KwElse) {
                    continue;
                }
                newline(&mut out, &mut at_start);
                if matches!(
                    t.kind,
                    KwEndmodule | KwEndinterface | KwEndpackage | KwEndprimitive
                ) {
                    out.push('\n');
                }
            }
            Ident | EscapedIdent if label.is_some() && prev.is_some_and(|p| p.kind == Colon) => {
                let owner = label.take().unwrap_or(KwBegin);
                if next.is_some_and(|n| n.kind == KwElse) {
                    continue;
                }
                newline(&mut out, &mut at_start);
                if is_opener(owner) {
                    indent += 1;
                } else if matches!(owner, KwEndmodule | KwEndinterface | KwEndpackage) {
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
    while out.ends_with('\n') && out.len() > 1 && out[..out.len() - 1].ends_with('\n') {
        out.pop();
    }
    if !out.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }
    out
}
