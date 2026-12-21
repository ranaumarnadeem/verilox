// SPDX-License-Identifier: Apache-2.0
use crate::keywords::{KeywordVersion, KwSet};

macro_rules! syntax_kinds {
    (
        tokens { $($tok:ident => $tok_name:literal,)* }
        keywords { $($kw:ident => $kw_text:literal @ $set:ident,)* }
        nodes { $($node:ident,)* }
    ) => {
        /// Kind of a token or syntax node.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[repr(u16)]
        #[non_exhaustive]
        #[allow(missing_docs)] // each variant is named after the token, keyword or construct it stands for
        pub enum SyntaxKind {
            $($tok,)*
            $($kw,)*
            $($node,)*
        }

        impl SyntaxKind {
            const ALL: &'static [SyntaxKind] = &[
                $(SyntaxKind::$tok,)*
                $(SyntaxKind::$kw,)*
                $(SyntaxKind::$node,)*
            ];

            /// The kind with discriminant `raw`; [`SyntaxKind::Error`] if there is none.
            pub fn from_raw(raw: u16) -> SyntaxKind {
                Self::ALL.get(raw as usize).copied().unwrap_or(SyntaxKind::Error)
            }

            /// Whether this kind is a syntax node rather than a token.
            pub fn is_node(self) -> bool {
                matches!(self, $(SyntaxKind::$node)|*)
            }

            /// The keyword spelled `text`, if it is one in `version`.
            pub fn keyword(text: &str, version: KeywordVersion) -> Option<SyntaxKind> {
                let (kind, set) = match text {
                    $($kw_text => (SyntaxKind::$kw, KwSet::$set),)*
                    _ => return None,
                };
                version.includes(set).then_some(kind)
            }

            /// Whether this kind is a keyword.
            pub fn is_keyword(self) -> bool {
                matches!(self, $(SyntaxKind::$kw)|*)
            }

            /// Spelling of punctuation and keywords; a short noun for other tokens;
            /// the variant name for nodes.
            pub fn name(self) -> &'static str {
                match self {
                    $(SyntaxKind::$tok => $tok_name,)*
                    $(SyntaxKind::$kw => $kw_text,)*
                    $(SyntaxKind::$node => stringify!($node),)*
                }
            }
        }
    };
}

impl SyntaxKind {
    /// Whitespace, newlines, comments, line continuations, and the text of
    /// directives, inactive branches and macro usages.
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            SyntaxKind::Whitespace
                | SyntaxKind::Newline
                | SyntaxKind::LineComment
                | SyntaxKind::BlockComment
                | SyntaxKind::LineContinuation
                | SyntaxKind::DirectiveTrivia
                | SyntaxKind::InactiveTrivia
                | SyntaxKind::MacroUseTrivia
        )
    }

    /// Punctuation or keyword, whose name is its spelling.
    pub fn is_fixed(self) -> bool {
        self.is_keyword() || (self >= SyntaxKind::LParen && self <= SyntaxKind::PipeDoubleArrow)
    }
}

syntax_kinds! {
    tokens {
        Whitespace => "whitespace",
        Newline => "newline",
        LineComment => "comment",
        BlockComment => "comment",
        LineContinuation => "line continuation",
        DirectiveTrivia => "directive",
        InactiveTrivia => "inactive text",
        MacroUseTrivia => "macro usage",
        Ident => "identifier",
        EscapedIdent => "escaped identifier",
        SystemIdent => "system name",
        IntLiteral => "number",
        IntegerBase => "number base",
        BasedDigits => "digits",
        UnbasedUnsized => "unbased unsized literal",
        RealLiteral => "real number",
        TimeLiteral => "time literal",
        StringLiteral => "string",
        Directive => "directive",
        MacroUsage => "macro",
        MacroQuote => "`\"",
        MacroEscapedQuote => "`\\`\"",
        MacroPaste => "``",
        Unknown => "unknown character",
        Eof => "end of file",
        LParen => "(",
        RParen => ")",
        LBracket => "[",
        RBracket => "]",
        LBrace => "{",
        RBrace => "}",
        AttrOpen => "(*",
        AttrClose => "*)",
        Semi => ";",
        Comma => ",",
        Dot => ".",
        DotStar => ".*",
        Colon => ":",
        ColonColon => "::",
        ColonEq => ":=",
        ColonSlash => ":/",
        Hash => "#",
        HashHash => "##",
        HashMinusHash => "#-#",
        HashEqHash => "#=#",
        At => "@",
        AtAt => "@@",
        Dollar => "$",
        Question => "?",
        Apostrophe => "'",
        ApostropheBrace => "'{",
        Plus => "+",
        Minus => "-",
        Star => "*",
        Slash => "/",
        Percent => "%",
        StarStar => "**",
        PlusPlus => "++",
        MinusMinus => "--",
        Eq => "=",
        PlusEq => "+=",
        MinusEq => "-=",
        StarEq => "*=",
        SlashEq => "/=",
        PercentEq => "%=",
        AmpEq => "&=",
        PipeEq => "|=",
        CaretEq => "^=",
        ShlEq => "<<=",
        ShrEq => ">>=",
        AShlEq => "<<<=",
        AShrEq => ">>>=",
        EqEq => "==",
        BangEq => "!=",
        EqEqEq => "===",
        BangEqEq => "!==",
        EqEqQuestion => "==?",
        BangEqQuestion => "!=?",
        Lt => "<",
        Le => "<=",
        Gt => ">",
        Ge => ">=",
        Shl => "<<",
        Shr => ">>",
        AShl => "<<<",
        AShr => ">>>",
        Bang => "!",
        AmpAmp => "&&",
        PipePipe => "||",
        Arrow => "->",
        DoubleArrow => "<->",
        ArrowArrow => "->>",
        AmpAmpAmp => "&&&",
        Amp => "&",
        Pipe => "|",
        Caret => "^",
        Tilde => "~",
        TildeAmp => "~&",
        TildePipe => "~|",
        TildeCaret => "~^",
        CaretTilde => "^~",
        PlusColon => "+:",
        MinusColon => "-:",
        PipeArrow => "|->",
        PipeDoubleArrow => "|=>",
    }
    keywords {
        KwAlways => "always" @ V1995,
        KwAnd => "and" @ V1995,
        KwAssign => "assign" @ V1995,
        KwBegin => "begin" @ V1995,
        KwBuf => "buf" @ V1995,
        KwBufif0 => "bufif0" @ V1995,
        KwBufif1 => "bufif1" @ V1995,
        KwCase => "case" @ V1995,
        KwCasex => "casex" @ V1995,
        KwCasez => "casez" @ V1995,
        KwCmos => "cmos" @ V1995,
        KwDeassign => "deassign" @ V1995,
        KwDefault => "default" @ V1995,
        KwDefparam => "defparam" @ V1995,
        KwDisable => "disable" @ V1995,
        KwEdge => "edge" @ V1995,
        KwElse => "else" @ V1995,
        KwEnd => "end" @ V1995,
        KwEndcase => "endcase" @ V1995,
        KwEndfunction => "endfunction" @ V1995,
        KwEndmodule => "endmodule" @ V1995,
        KwEndprimitive => "endprimitive" @ V1995,
        KwEndspecify => "endspecify" @ V1995,
        KwEndtable => "endtable" @ V1995,
        KwEndtask => "endtask" @ V1995,
        KwEvent => "event" @ V1995,
        KwFor => "for" @ V1995,
        KwForce => "force" @ V1995,
        KwForever => "forever" @ V1995,
        KwFork => "fork" @ V1995,
        KwFunction => "function" @ V1995,
        KwHighz0 => "highz0" @ V1995,
        KwHighz1 => "highz1" @ V1995,
        KwIf => "if" @ V1995,
        KwIfnone => "ifnone" @ V1995,
        KwInitial => "initial" @ V1995,
        KwInout => "inout" @ V1995,
        KwInput => "input" @ V1995,
        KwInteger => "integer" @ V1995,
        KwJoin => "join" @ V1995,
        KwLarge => "large" @ V1995,
        KwMacromodule => "macromodule" @ V1995,
        KwMedium => "medium" @ V1995,
        KwModule => "module" @ V1995,
        KwNand => "nand" @ V1995,
        KwNegedge => "negedge" @ V1995,
        KwNmos => "nmos" @ V1995,
        KwNor => "nor" @ V1995,
        KwNot => "not" @ V1995,
        KwNotif0 => "notif0" @ V1995,
        KwNotif1 => "notif1" @ V1995,
        KwOr => "or" @ V1995,
        KwOutput => "output" @ V1995,
        KwParameter => "parameter" @ V1995,
        KwPmos => "pmos" @ V1995,
        KwPosedge => "posedge" @ V1995,
        KwPrimitive => "primitive" @ V1995,
        KwPull0 => "pull0" @ V1995,
        KwPull1 => "pull1" @ V1995,
        KwPulldown => "pulldown" @ V1995,
        KwPullup => "pullup" @ V1995,
        KwRcmos => "rcmos" @ V1995,
        KwReal => "real" @ V1995,
        KwRealtime => "realtime" @ V1995,
        KwReg => "reg" @ V1995,
        KwRelease => "release" @ V1995,
        KwRepeat => "repeat" @ V1995,
        KwRnmos => "rnmos" @ V1995,
        KwRpmos => "rpmos" @ V1995,
        KwRtran => "rtran" @ V1995,
        KwRtranif0 => "rtranif0" @ V1995,
        KwRtranif1 => "rtranif1" @ V1995,
        KwScalared => "scalared" @ V1995,
        KwSmall => "small" @ V1995,
        KwSpecify => "specify" @ V1995,
        KwSpecparam => "specparam" @ V1995,
        KwStrong0 => "strong0" @ V1995,
        KwStrong1 => "strong1" @ V1995,
        KwSupply0 => "supply0" @ V1995,
        KwSupply1 => "supply1" @ V1995,
        KwTable => "table" @ V1995,
        KwTask => "task" @ V1995,
        KwTime => "time" @ V1995,
        KwTran => "tran" @ V1995,
        KwTranif0 => "tranif0" @ V1995,
        KwTranif1 => "tranif1" @ V1995,
        KwTri => "tri" @ V1995,
        KwTri0 => "tri0" @ V1995,
        KwTri1 => "tri1" @ V1995,
        KwTriand => "triand" @ V1995,
        KwTrior => "trior" @ V1995,
        KwTrireg => "trireg" @ V1995,
        KwVectored => "vectored" @ V1995,
        KwWait => "wait" @ V1995,
        KwWand => "wand" @ V1995,
        KwWeak0 => "weak0" @ V1995,
        KwWeak1 => "weak1" @ V1995,
        KwWhile => "while" @ V1995,
        KwWire => "wire" @ V1995,
        KwWor => "wor" @ V1995,
        KwXnor => "xnor" @ V1995,
        KwXor => "xor" @ V1995,
        KwCell => "cell" @ V2001Config,
        KwConfig => "config" @ V2001Config,
        KwDesign => "design" @ V2001Config,
        KwEndconfig => "endconfig" @ V2001Config,
        KwIncdir => "incdir" @ V2001Config,
        KwInclude => "include" @ V2001Config,
        KwInstance => "instance" @ V2001Config,
        KwLiblist => "liblist" @ V2001Config,
        KwLibrary => "library" @ V2001Config,
        KwUse => "use" @ V2001Config,
        KwAutomatic => "automatic" @ V2001,
        KwEndgenerate => "endgenerate" @ V2001,
        KwGenerate => "generate" @ V2001,
        KwGenvar => "genvar" @ V2001,
        KwLocalparam => "localparam" @ V2001,
        KwNoshowcancelled => "noshowcancelled" @ V2001,
        KwPulsestyleOndetect => "pulsestyle_ondetect" @ V2001,
        KwPulsestyleOnevent => "pulsestyle_onevent" @ V2001,
        KwShowcancelled => "showcancelled" @ V2001,
        KwSigned => "signed" @ V2001,
        KwUnsigned => "unsigned" @ V2001,
        KwUwire => "uwire" @ V2005,
        KwAlias => "alias" @ Sv2005,
        KwAlwaysComb => "always_comb" @ Sv2005,
        KwAlwaysFf => "always_ff" @ Sv2005,
        KwAlwaysLatch => "always_latch" @ Sv2005,
        KwAssert => "assert" @ Sv2005,
        KwAssume => "assume" @ Sv2005,
        KwBefore => "before" @ Sv2005,
        KwBind => "bind" @ Sv2005,
        KwBins => "bins" @ Sv2005,
        KwBinsof => "binsof" @ Sv2005,
        KwBit => "bit" @ Sv2005,
        KwBreak => "break" @ Sv2005,
        KwByte => "byte" @ Sv2005,
        KwChandle => "chandle" @ Sv2005,
        KwClass => "class" @ Sv2005,
        KwClocking => "clocking" @ Sv2005,
        KwConst => "const" @ Sv2005,
        KwConstraint => "constraint" @ Sv2005,
        KwContext => "context" @ Sv2005,
        KwContinue => "continue" @ Sv2005,
        KwCover => "cover" @ Sv2005,
        KwCovergroup => "covergroup" @ Sv2005,
        KwCoverpoint => "coverpoint" @ Sv2005,
        KwCross => "cross" @ Sv2005,
        KwDist => "dist" @ Sv2005,
        KwDo => "do" @ Sv2005,
        KwEndclass => "endclass" @ Sv2005,
        KwEndclocking => "endclocking" @ Sv2005,
        KwEndgroup => "endgroup" @ Sv2005,
        KwEndinterface => "endinterface" @ Sv2005,
        KwEndpackage => "endpackage" @ Sv2005,
        KwEndprogram => "endprogram" @ Sv2005,
        KwEndproperty => "endproperty" @ Sv2005,
        KwEndsequence => "endsequence" @ Sv2005,
        KwEnum => "enum" @ Sv2005,
        KwExpect => "expect" @ Sv2005,
        KwExport => "export" @ Sv2005,
        KwExtends => "extends" @ Sv2005,
        KwExtern => "extern" @ Sv2005,
        KwFinal => "final" @ Sv2005,
        KwFirstMatch => "first_match" @ Sv2005,
        KwForeach => "foreach" @ Sv2005,
        KwForkjoin => "forkjoin" @ Sv2005,
        KwIff => "iff" @ Sv2005,
        KwIgnoreBins => "ignore_bins" @ Sv2005,
        KwIllegalBins => "illegal_bins" @ Sv2005,
        KwImport => "import" @ Sv2005,
        KwInside => "inside" @ Sv2005,
        KwInt => "int" @ Sv2005,
        KwInterface => "interface" @ Sv2005,
        KwIntersect => "intersect" @ Sv2005,
        KwJoinAny => "join_any" @ Sv2005,
        KwJoinNone => "join_none" @ Sv2005,
        KwLocal => "local" @ Sv2005,
        KwLogic => "logic" @ Sv2005,
        KwLongint => "longint" @ Sv2005,
        KwMatches => "matches" @ Sv2005,
        KwModport => "modport" @ Sv2005,
        KwNew => "new" @ Sv2005,
        KwNull => "null" @ Sv2005,
        KwPackage => "package" @ Sv2005,
        KwPacked => "packed" @ Sv2005,
        KwPriority => "priority" @ Sv2005,
        KwProgram => "program" @ Sv2005,
        KwProperty => "property" @ Sv2005,
        KwProtected => "protected" @ Sv2005,
        KwPure => "pure" @ Sv2005,
        KwRand => "rand" @ Sv2005,
        KwRandc => "randc" @ Sv2005,
        KwRandcase => "randcase" @ Sv2005,
        KwRandsequence => "randsequence" @ Sv2005,
        KwRef => "ref" @ Sv2005,
        KwReturn => "return" @ Sv2005,
        KwSequence => "sequence" @ Sv2005,
        KwShortint => "shortint" @ Sv2005,
        KwShortreal => "shortreal" @ Sv2005,
        KwSolve => "solve" @ Sv2005,
        KwStatic => "static" @ Sv2005,
        KwString => "string" @ Sv2005,
        KwStruct => "struct" @ Sv2005,
        KwSuper => "super" @ Sv2005,
        KwTagged => "tagged" @ Sv2005,
        KwThis => "this" @ Sv2005,
        KwThroughout => "throughout" @ Sv2005,
        KwTimeprecision => "timeprecision" @ Sv2005,
        KwTimeunit => "timeunit" @ Sv2005,
        KwType => "type" @ Sv2005,
        KwTypedef => "typedef" @ Sv2005,
        KwUnion => "union" @ Sv2005,
        KwUnique => "unique" @ Sv2005,
        KwVar => "var" @ Sv2005,
        KwVirtual => "virtual" @ Sv2005,
        KwVoid => "void" @ Sv2005,
        KwWaitOrder => "wait_order" @ Sv2005,
        KwWildcard => "wildcard" @ Sv2005,
        KwWith => "with" @ Sv2005,
        KwWithin => "within" @ Sv2005,
        KwAcceptOn => "accept_on" @ Sv2009,
        KwChecker => "checker" @ Sv2009,
        KwEndchecker => "endchecker" @ Sv2009,
        KwEventually => "eventually" @ Sv2009,
        KwGlobal => "global" @ Sv2009,
        KwImplies => "implies" @ Sv2009,
        KwLet => "let" @ Sv2009,
        KwNexttime => "nexttime" @ Sv2009,
        KwRejectOn => "reject_on" @ Sv2009,
        KwRestrict => "restrict" @ Sv2009,
        KwSAlways => "s_always" @ Sv2009,
        KwSEventually => "s_eventually" @ Sv2009,
        KwSNexttime => "s_nexttime" @ Sv2009,
        KwSUntil => "s_until" @ Sv2009,
        KwSUntilWith => "s_until_with" @ Sv2009,
        KwStrong => "strong" @ Sv2009,
        KwSyncAcceptOn => "sync_accept_on" @ Sv2009,
        KwSyncRejectOn => "sync_reject_on" @ Sv2009,
        KwUnique0 => "unique0" @ Sv2009,
        KwUntil => "until" @ Sv2009,
        KwUntilWith => "until_with" @ Sv2009,
        KwUntyped => "untyped" @ Sv2009,
        KwWeak => "weak" @ Sv2009,
        KwImplements => "implements" @ Sv2012,
        KwInterconnect => "interconnect" @ Sv2012,
        KwNettype => "nettype" @ Sv2012,
        KwSoft => "soft" @ Sv2012,
    }
    nodes {
        SourceFile,
        Error,
        Attribute,
        Name,
        EndLabel,
        ModuleDecl,
        InterfaceDecl,
        PackageDecl,
        PrimitiveDecl,
        ConfigDecl,
        ParamPortList,
        ParamDecl,
        ParamAssign,
        PortList,
        AnsiPort,
        NonAnsiPortList,
        NonAnsiPort,
        InterfacePortType,
        ImportDecl,
        ImportItem,
        ExportDecl,
        DataDecl,
        NetDecl,
        PortDecl,
        TypedefDecl,
        NettypeDecl,
        Declarator,
        DataType,
        TypeName,
        StructType,
        StructMember,
        EnumType,
        Enumerator,
        PackedDim,
        UnpackedDim,
        Strength,
        DelayControl,
        EventControl,
        EventExpr,
        ContinuousAssign,
        AssignItem,
        AlwaysConstruct,
        InitialConstruct,
        FinalConstruct,
        GenvarDecl,
        GenerateRegion,
        LoopGenerate,
        IfGenerate,
        CaseGenerate,
        CaseGenerateItem,
        GenerateBlock,
        GenvarInit,
        Instantiation,
        ParamValueAssign,
        HierInstance,
        ArgList,
        OrderedArg,
        NamedArg,
        WildcardArg,
        GateInstantiation,
        GateInstance,
        FunctionDecl,
        TaskDecl,
        TfPortList,
        TfPort,
        DefparamDecl,
        DefparamAssign,
        ModportDecl,
        ModportItem,
        ModportPort,
        TimeunitDecl,
        SpecifyBlock,
        UdpPortList,
        UdpTable,
        UdpEntry,
        UdpInitial,
        VerifSkip,
        SeqBlock,
        ParBlock,
        IfStmt,
        CaseStmt,
        CaseItem,
        ForStmt,
        ForInit,
        WhileStmt,
        DoWhileStmt,
        RepeatStmt,
        ForeverStmt,
        ForeachStmt,
        ForeachVars,
        ReturnStmt,
        BreakStmt,
        ContinueStmt,
        AssignStmt,
        ExprStmt,
        TimingStmt,
        WaitStmt,
        DisableStmt,
        NullStmt,
        LabeledStmt,
        EventTriggerStmt,
        ProcAssignStmt,
        NameExpr,
        ScopedName,
        MemberExpr,
        SelectExpr,
        CallExpr,
        SystemCallExpr,
        LiteralExpr,
        ParenExpr,
        UnaryExpr,
        BinaryExpr,
        ConditionalExpr,
        InsideExpr,
        RangeExpr,
        ConcatExpr,
        ReplicationExpr,
        StreamingExpr,
        AssignPatternExpr,
        PatternItem,
        CastExpr,
        TypeRefExpr,
        NewExpr,
        IncDecExpr,
        AssignExpr,
        MinTypMaxExpr,
        LetDecl,
        LetPortList,
        LetPort,
        WithClause,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_sets_follow_versions() {
        let v2005 = KeywordVersion::V1364_2005;
        assert_eq!(SyntaxKind::keyword("logic", v2005), None);
        assert_eq!(
            SyntaxKind::keyword("uwire", v2005),
            Some(SyntaxKind::KwUwire)
        );
        assert_eq!(
            SyntaxKind::keyword("logic", KeywordVersion::default()),
            Some(SyntaxKind::KwLogic)
        );
        assert_eq!(
            SyntaxKind::keyword("config", KeywordVersion::V1364_2001Noconfig),
            None
        );
        assert_eq!(
            SyntaxKind::keyword("generate", KeywordVersion::V1364_2001Noconfig),
            Some(SyntaxKind::KwGenerate)
        );
        assert_eq!(
            SyntaxKind::keyword("soft", KeywordVersion::V1800_2009),
            None
        );
        assert_eq!(SyntaxKind::keyword("notakeyword", v2005), None);
        assert!(SyntaxKind::KwModule.is_keyword());
        assert!(!SyntaxKind::Ident.is_keyword());
    }
}
