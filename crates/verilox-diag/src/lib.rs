// SPDX-License-Identifier: Apache-2.0
//! Diagnostic codes, severities and rendering for verilox

use std::fmt;

use verilox_span::{SourceDb, Span};

/// How serious a diagnostic is, from the first letter of its code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// `E-` codes.
    Error,
    /// `W-` codes.
    Warning,
    /// `N-` codes.
    Note,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
        })
    }
}

macro_rules! codes {
    ($($variant:ident => $code:literal, $desc:literal;)*) => {
        /// A stable diagnostic code.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[non_exhaustive]
        pub enum Code {
            $(#[doc = $desc] $variant,)*
        }

        impl Code {
            /// Every code, in registry order.
            pub const ALL: &'static [Code] = &[$(Code::$variant,)*];

            /// The code as written in fixtures and output, such as `E-MACRO-ARGS`.
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Code::$variant => $code,)*
                }
            }

            /// One-line meaning of the code.
            pub fn description(self) -> &'static str {
                match self {
                    $(Code::$variant => $desc,)*
                }
            }
        }
    };
}

codes! {
    MacroUndefined => "E-MACRO-UNDEFINED", "Use of an undefined macro";
    MacroArgs => "E-MACRO-ARGS", "Wrong number of macro arguments, or unterminated argument list";
    MacroRecursion => "E-MACRO-RECURSION", "Macro expands to itself";
    MacroRedefined => "W-MACRO-REDEFINED", "Macro redefined; last definition wins";
    IncludeCycle => "E-INCLUDE-CYCLE", "Recursive `include without a guard";
    IncludeNotFound => "E-INCLUDE-NOT-FOUND", "Include file not found on the search path";
    UnterminatedConditional => "E-UNTERMINATED-CONDITIONAL", "`ifdef without `endif";
    StrayDirective => "E-STRAY-DIRECTIVE", "`else, `elsif or `endif without `ifdef";
    BadDirective => "E-BAD-DIRECTIVE", "Malformed compiler directive";
    PragmaUnknown => "N-PRAGMA-UNKNOWN", "Unknown `pragma ignored";
    ResetAll => "E-RESETALL", "`resetall inside a design element";
    TranslateOff => "E-TRANSLATE-OFF", "translate_off comment without a matching translate_on before the end of the file";
    BadDigit => "E-BAD-DIGIT", "Digit not valid for the literal's base";
    BadLiteralSize => "E-BAD-LITERAL-SIZE", "Literal size of zero, or wider than 2^24 - 1 bits";
    UnterminatedString => "E-UNTERMINATED-STRING", "Newline or end of file inside a string";
    UnterminatedComment => "E-UNTERMINATED-COMMENT", "Block comment without */";
    UnexpectedChar => "E-UNEXPECTED-CHAR", "Character that cannot start a token";
    ExpectedToken => "E-EXPECTED-TOKEN", "Parser expected a specific token";
    NestingDepth => "E-NESTING-DEPTH", "Nesting deeper than the parser supports";
    VerifSkip => "W-VERIF-SKIP", "Verification construct skipped";
    VerifSkipStrict => "E-VERIF-SKIP", "Verification construct skipped, in strict mode";
    NonSynth => "N-NONSYNTH", "Non-synthesizable construct kept but ignored by analysis";
    Undeclared => "E-UNDECLARED", "Undeclared identifier";
    UnknownModule => "E-UNKNOWN-MODULE", "Instance of an undefined module";
    InstanceName => "E-INSTANCE-NAME", "Instance without a name of something that is not a primitive";
    ModportDir => "E-MODPORT-DIR", "Signal driven against its modport direction";
    ParamLocal => "E-PARAM-LOCAL", "Override of a localparam";
    ParamUnknown => "E-PARAM-UNKNOWN", "Override of a parameter that does not exist";
    PortUnknown => "E-PORT-UNKNOWN", "Connection to a port that does not exist";
    EnumDup => "E-ENUM-DUP", "Duplicate enum value";
    EnumValue => "E-ENUM-VALUE", "Sized enum value whose size differs from the enum base type";
    EnumAssign => "E-ENUM-ASSIGN", "Value that is not of the enum type assigned to an enum variable";
    UnknownType => "E-UNKNOWN-TYPE", "Type name that nothing declares, or a forward typedef that is never completed";
    Specparam => "E-SPECPARAM", "Specparam used in the value of a parameter";
    PackedInit => "E-PACKED-INIT", "Default value on a member of a packed structure";
    SelectWidth => "E-SELECT-WIDTH", "Indexed part-select whose width is not positive";
    StreamWidth => "E-STREAM-WIDTH", "Stream wider than the value it is assigned to";
    PatternCount => "E-PATTERN-COUNT", "Positional assignment pattern with the wrong number of values";
    Redeclared => "E-REDECLARED", "Name declared twice in one scope";
    VarDrivers => "E-VAR-DRIVERS", "Variable with a continuous driver and another driver";
    ProcNet => "E-PROC-NET", "Procedural assignment to a net";
    VoidReturn => "E-VOID-RETURN", "Return with a value from a void function";
    WidthLimit => "E-WIDTH-LIMIT", "Dimension or packed type wider than 2^24 - 1 bits";
    ElabLimit => "E-ELAB-LIMIT", "Instance array, generate loop, design or constant function over the supported size";
    GenvarRepeat => "E-GENVAR-REPEAT", "Generate loop whose genvar has the same value twice";
    RecursiveInst => "E-RECURSIVE-INST", "Unbounded recursive instantiation";
    NotExpanded => "E-NOT-EXPANDED", "Dataflow of a design whose instances are not expanded";
    Defparam => "W-DEFPARAM", "defparam used";
    WidthTrunc => "W-WIDTH-TRUNC", "Assignment truncates the value";
    LiteralTrunc => "W-LITERAL-TRUNC", "Literal value does not fit its size";
    PortWidth => "W-PORT-WIDTH", "Port connected with a different width";
    ImplicitNet => "N-IMPLICIT-NET", "Implicit net created";
    Blackbox => "N-BLACKBOX", "Undefined module treated as a black-box cell";
    Unconnected => "N-UNCONNECTED", "Input port left unconnected";
    MultiDriver => "W-MULTI-DRIVER", "Same bits driven by more than one driver";
    LatchInferred => "W-LATCH-INFERRED", "Latch inferred from incomplete assignment";
    CombLoop => "W-COMB-LOOP", "Combinational loop";
    CaseCovered => "W-CASE-COVERED", "Case item that is never chosen, as an earlier one covers it";
    Sensitivity => "W-SENSITIVITY", "Sensitivity list without a signal that the block reads";
    Race => "W-RACE", "Blocking assignment that another block reads on the same clock edge";
    LoopUnroll => "W-LOOP-UNROLL", "Loop whose iterations are not known";
    Unfollowed => "W-UNFOLLOWED", "Construct whose effect the dataflow does not have, or has only in part";
    ReadMem => "W-READMEM", "Memory contents file that cannot be read, or text in it that is not an address or a word";
    Undriven => "W-UNDRIVEN", "Signal, or bits of one, read but never driven";
    Unused => "N-UNUSED", "Signal driven but never read";
    EmitUnsupported => "E-EMIT-UNSUPPORTED", "Construct the elaborated Verilog output cannot represent";
    RtlilUnsupported => "E-RTLIL-UNSUPPORTED", "Construct the RTLIL output cannot represent";
}

impl Code {
    /// Severity implied by the code's prefix.
    pub fn severity(self) -> Severity {
        match self.as_str().as_bytes().first() {
            Some(b'E') => Severity::Error,
            Some(b'W') => Severity::Warning,
            _ => Severity::Note,
        }
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Extra context attached to a diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Note {
    /// Where the note points, if anywhere.
    pub span: Option<Span>,
    /// Note text.
    pub message: String,
}

/// One problem found in the input.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Diagnostic {
    /// Stable code.
    pub code: Code,
    /// Primary location.
    pub span: Span,
    /// Lowercase message without a trailing period, naming the construct.
    pub message: String,
    /// Context such as macro expansion traces.
    pub notes: Vec<Note>,
}

impl Diagnostic {
    /// A diagnostic without notes.
    pub fn new(code: Code, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            code,
            span,
            message: message.into(),
            notes: Vec::new(),
        }
    }

    /// Adds a note.
    pub fn with_note(mut self, span: Option<Span>, message: impl Into<String>) -> Diagnostic {
        self.notes.push(Note {
            span,
            message: message.into(),
        });
        self
    }

    /// Severity of the code.
    pub fn severity(&self) -> Severity {
        self.code.severity()
    }

    /// `file:line:col: severity[CODE]: message`, then one line per note.
    pub fn render(&self, db: &SourceDb) -> String {
        let loc = db.location(self.span);
        let mut out = format!(
            "{}:{}:{}: {}[{}]: {}",
            loc.name,
            loc.pos.line,
            loc.pos.col,
            self.severity(),
            self.code,
            self.message
        );
        for note in &self.notes {
            out.push_str("\n  note: ");
            if let Some(span) = note.span {
                let l = db.location(span);
                out.push_str(&format!("{}:{}:{}: ", l.name, l.pos.line, l.pos.col));
            }
            out.push_str(&note.message);
        }
        out
    }
}

/// Whether any diagnostic is an error.
pub fn has_errors(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.severity() == Severity::Error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_well_formed_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for code in Code::ALL {
            let s = code.as_str();
            let (prefix, rest) = s.split_once('-').unwrap();
            assert!(matches!(prefix, "E" | "W" | "N"), "{s}");
            assert!(rest
                .split('-')
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_uppercase())));
            assert!(seen.insert(s), "duplicate {s}");
            assert!(!code.description().is_empty());
        }
    }

    #[test]
    fn severity_follows_prefix() {
        assert_eq!(Code::MacroArgs.severity(), Severity::Error);
        assert_eq!(Code::MacroRedefined.severity(), Severity::Warning);
        assert_eq!(Code::PragmaUnknown.severity(), Severity::Note);
    }

    #[test]
    fn render_includes_notes() {
        let mut db = SourceDb::new();
        let f = db.add("a.sv", "abc\ndef\n");
        let d = Diagnostic::new(
            Code::MacroUndefined,
            Span::new(f, 5, 6),
            "undefined macro 'X'",
        )
        .with_note(Some(Span::new(f, 0, 1)), "defined here");
        assert_eq!(
            d.render(&db),
            "a.sv:2:2: error[E-MACRO-UNDEFINED]: undefined macro 'X'\n  note: a.sv:1:1: defined here"
        );
    }
}
