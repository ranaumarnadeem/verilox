// SPDX-License-Identifier: Apache-2.0
use verilox_hir::internal as ast;
use verilox_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

/// Replaces references while printing, for elaborated output.
pub(crate) trait Rename {
    /// Text for an identifier reference (a `NameExpr`, or a member or
    /// select chain that names one object), or `None` to print it as
    /// written.
    fn reference(&self, e: &SyntaxNode) -> Option<String>;
    /// Text for a name declared in a node of kind `parent`, or `None` to
    /// keep it.
    fn declared(&self, name: &str, parent: SyntaxKind) -> Option<String>;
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
        if parent == LiteralExpr
            && self
                .toks
                .last()
                .is_some_and(|t| t.parent == LiteralExpr && t.glue_next)
        {
            glue_prev = true;
        }
        if parent == LiteralExpr {
            glue_next = matches!(kind, IntLiteral | IntegerBase);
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
        self.push(t.text(), k, parent);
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
        self.children(n);
    }

    fn children(&mut self, n: &SyntaxNode) {
        let k = n.kind();
        for el in n.children_with_tokens() {
            match el {
                rowan::NodeOrToken::Token(t) => self.token(&t, k),
                rowan::NodeOrToken::Node(c) => match c.kind() {
                    SyntaxKind::Name => self.name(&c),
                    _ => self.node(&c),
                },
            }
        }
    }

    fn name(&mut self, n: &SyntaxNode) {
        let parent = n.parent().map_or(SyntaxKind::Error, |p| p.kind());
        let renamed = self
            .rename
            .and_then(|r| ast::name_text(n).and_then(|t| r.declared(&t, parent)));
        match renamed {
            Some(text) => {
                let kind = if text.starts_with('\\') {
                    SyntaxKind::EscapedIdent
                } else {
                    SyntaxKind::Ident
                };
                self.push(text, kind, SyntaxKind::Name);
            }
            None => self.children(n),
        }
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
            let kind = if text.starts_with('\\') {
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
        let sub = ast::exprs(e);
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
                        rowan::NodeOrToken::Node(c) if ast::is_expr(c.kind()) => {
                            self.expr(&c, UNARY)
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
            SelectExpr | MemberExpr | CallExpr => {
                let mut first = true;
                for el in e.children_with_tokens() {
                    match el {
                        rowan::NodeOrToken::Token(t) => self.token(&t, e.kind()),
                        rowan::NodeOrToken::Node(c) if ast::is_expr(c.kind()) => {
                            self.expr(&c, if first { PRIMARY } else { 0 });
                            first = false;
                        }
                        rowan::NodeOrToken::Node(c) if c.kind() == Name => self.name(&c),
                        rowan::NodeOrToken::Node(c) => self.node(&c),
                    }
                }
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

/// Lays tokens out: single spaces, a line per statement or declaration,
/// two-space indentation inside blocks.
pub(crate) fn layout(toks: &[Tok]) -> String {
    use SyntaxKind::*;
    let mut out = String::new();
    let mut indent: usize = 0;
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
            out.push_str(&"  ".repeat(indent));
            at_start = false;
        } else if let Some(p) = prev {
            let merge = p.text.chars().last().is_some_and(operator_char)
                && t.text.chars().next().is_some_and(operator_char);
            let escaped = p.kind == EscapedIdent;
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
