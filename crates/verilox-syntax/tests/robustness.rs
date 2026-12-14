// SPDX-License-Identifier: Apache-2.0
//! The lexer, preprocessor and parser on generated SystemVerilog fragments
//! and random bytes: no panics, lossless round-trips, deterministic output.

use proptest::prelude::*;
use verilox_span::SourceDb;
use verilox_syntax::internal::lex;
use verilox_syntax::{
    node_text, parse, preprocess, KeywordVersion, Options, Parse, ParseOptions, SyntaxKind,
};

const KEYWORDS: &str = "
    module endmodule macromodule interface endinterface package endpackage program endprogram
    class endclass primitive endprimitive table endtable config endconfig design liblist library
    input output inout ref wire reg logic bit byte shortint int longint integer time real
    realtime shortreal string event void tri tri0 tri1 triand trireg wand wor uwire supply0
    supply1 signed unsigned packed struct union tagged enum typedef type parameter localparam
    specparam defparam genvar generate endgenerate assign deassign force release always
    always_ff always_comb always_latch initial final begin end fork join join_any join_none if
    else iff case casez casex endcase default inside unique unique0 priority for foreach while
    do repeat forever break continue return disable wait posedge negedge edge or and not buf
    nand nor xor xnor bufif0 notif1 pullup pulldown nmos rtranif1 function endfunction task
    endtask automatic static const var import export modport clocking endclocking property
    endproperty sequence endsequence assert assume cover restrict expect covergroup endgroup
    coverpoint bins checker endchecker constraint rand randc virtual extern pure this super null
    new specify endspecify timeunit timeprecision strong0 weak1 highz0 pull1 small large
    scalared vectored matches with dist let interconnect nettype soft $unit $root
";

const IDENTS: &str = "
    a b c clk rst_n data_q m p x _x a$b A B X \\esc+ident \\a[0] \\ \\\\ $display $clog2
    $bits $signed $finish $ $fatal $$
";

const OPERATORS: &str = "
    + - * / % ** = == != === !== ==? !=? < <= > >= << >> <<< >>> & && &&& | || ^ ~^ ^~ ~& ~| ~ !
    ? : :: ; , . .* @ @* # ## #0 -> ->> <-> |-> |=> #-# #=# += -= *= /= %= &= |= ^= <<= >>=
    <<<= >>>= ++ -- +: -: :/ := ' '{ { } ( ) [ ] {{ }} (( )) [[ ]] '( (*) @(*)
";

const LITERALS: &str = "
    0 1 42 1_000 '0 '1 'x 'z 'X 'Z 'b1 'b0101_xz? 4'b10xz 4'B1?0Z 8'hFF 8'h_ff 'hx 'hZ 'sb1
    32'sd5 -8'sd3 12'o7_7 1'bz 4'b? 'd? 'dx 'dxz 3'd8 0'h1 00'b1 3'b2 'o9 'h 16'h 8'
    99999999999999999999'h1 4294967296'b1 1.5 2.0e-3 1e10 1E+3 1e 1. .5 3.14ns 10ps 1s 100fs
    1_0us 2ms 1.5e3ps 1step 1'b1x 's 'sh 4'sb 1__ 0_
";

const STRINGS: &[&str] = &[
    "\"\"",
    "\"abc\"",
    "\"a\\nb\"",
    "\"\\\"\"",
    "\"\\\\\"",
    "\"\\x41\\101\\t\\v\\f\\a\\777\\x\"",
    "\"\\\nline\"",
    "\"\\\r\ncrlf\"",
    "\"unterminated",
    "\"\"\"triple\"\"\"",
    "\"\"\"multi\nline \\\"\"\" \"\"\"",
    "\"\"\"unterminated triple",
    "\"\"\"",
    "\"with `B inside\"",
    "\"tail\\",
    "\"%d %h %b\"",
    "\"\\\"",
    "\"a, b\"",
    "\"// not a comment\"",
    "\"/* not a comment */\"",
];

const COMMENTS: &[&str] = &[
    "// line",
    "// `define HIDDEN 1",
    "/* block */",
    "/**/",
    "/*/ */",
    "/* /* nested */ */",
    "/* unterminated",
    "/* multi\nline */",
    "//",
    "/* `ifdef X */",
    "*/",
    "/*",
    "// \\",
    "/* \"string\" */",
];

const DIRECTIVES: &[&str] = &[
    "`begin_keywords \"1364-1995\"",
    "`begin_keywords \"1364-2001\"",
    "`begin_keywords \"1364-2001-noconfig\"",
    "`begin_keywords \"1364-2005\"",
    "`begin_keywords \"1800-2005\"",
    "`begin_keywords \"1800-2009\"",
    "`begin_keywords \"1800-2012\"",
    "`begin_keywords \"1800-2017\"",
    "`begin_keywords \"1800-2023\"",
    "`begin_keywords \"bogus\"",
    "`begin_keywords",
    "`end_keywords",
    "`celldefine",
    "`endcelldefine",
    "`default_decay_time 10",
    "`default_decay_time infinite",
    "`default_nettype none",
    "`default_nettype wire",
    "`default_nettype tri1",
    "`default_nettype bogus",
    "`default_nettype",
    "`default_trireg_strength 30",
    "`delay_mode_distributed",
    "`delay_mode_path",
    "`delay_mode_unit",
    "`delay_mode_zero",
    "`include \"missing.svh\"",
    "`include <missing.svh>",
    "`include <unterminated",
    "`include `F",
    "`include `UNDEFINED",
    "`include",
    "`include 42",
    "`line 10 \"foo.sv\" 0",
    "`line 1 \"a.v\" 1",
    "`line 99999999999 \"b.v\" 2",
    "`line 5 \"c.v\" 3",
    "`line 0 \"d.v\" 0",
    "`line",
    "`line x",
    "`line 7",
    "`nounconnected_drive",
    "`unconnected_drive pull0",
    "`unconnected_drive pull1",
    "`unconnected_drive bogus",
    "`pragma protect begin",
    "`pragma",
    "`pragma once",
    "`pragma x = (1, \"s\")",
    "`resetall",
    "`timescale 1ns/1ps",
    "`timescale 10 us / 100 fs",
    "`timescale 100s/1fs",
    "`timescale 1ps/1ns",
    "`timescale 3ns/1ps",
    "`timescale",
    "`timescale 1ns",
    "`timescale 1 ns /",
    "`undef A",
    "`undef C",
    "`undef",
    "`undef UNDEFINED",
    "`undefineall",
    "`__FILE__",
    "`__LINE__",
    "`ifdef A",
    "`ifdef UNDEFINED",
    "`ifndef A",
    "`ifndef B",
    "`ifdef (A && !B)",
    "`ifdef (A || (B -> C))",
    "`ifdef (A <-> B)",
    "`ifdef (",
    "`ifdef ()",
    "`ifdef",
    "`elsif B",
    "`elsif",
    "`else",
    "`endif",
    "`ifdef A\n`ifdef B\n`else\n`endif\n`endif",
    "`ifndef A\n`elsif B\n`elsif C\n`else\n`endif",
    "`ifdef UNDEFINED\n\"unterminated\n/* open\n`else\n`endif",
];

const DEFINES: &[&str] = &[
    "`define A\n",
    "`define B 1\n",
    "`define C(x) x + 1\n",
    "`define D(x, y = 2) {x, y}\n",
    "`define E(a, b =) a``_``b\n",
    "`define S(x) `\"x`\"\n",
    "`define Q(x) `\"x `\\`\"q`\\`\"`\"\n",
    "`define M(a) begin \\\n  a; \\\n end\n",
    "`define CRLF(x) x \\\r\n x\r\n",
    "`define R `R\n",
    "`define RR `RR `RR\n",
    "`define P(x) `P(x)\n",
    "`define T `U\n",
    "`define U `T\n",
    "`define EMPTY()\n",
    "`define F \"missing.svh\"\n",
    "`define N(x) `C(x) `B\n",
    "`define G(a, b, c, d) a b c d\n",
    "`define W(x) (x) // comment\n",
    "`define K(x) /* c */ x\n",
    "`define K2(x) /* multi\nline */ x\n",
    "`define DEF(x = (1, 2), y = \"s,t\") x y\n",
    "`define PASTE(a) a``1\n",
    "`define PASTE2 x``y\n",
    "`define PASTE3 ``\n",
    "`define STR2(x) `\"`x`\"\n",
    "`define STR3 `\"\n",
    "`define DIR `ifdef A 1 `else 0 `endif\n",
    "`define DEFINE `define X 1\n",
    "`define UNDEF `undef A\n",
    "`define LINE `__LINE__ `__FILE__\n",
    "`define LONG(a) a a a a a a a a\n",
    "`define TWICE(a) `LONG(a) `LONG(a)\n",
    "`define MOD(n) module n; endmodule\n",
    "`define TAIL \\",
    "`define 1bad\n",
    "`define\n",
    "`define A(\n",
    "`define A(x x) x\n",
    "`define A(x,) x\n",
    "`define A(=1) x\n",
    "`define A (x) x\n",
    "`define endmodule\n",
    "`define define 1\n",
    "`define __LINE__ 5\n",
    "`define \\esc 1\n",
];

const USES: &[&str] = &[
    "`A",
    "`B",
    "`C(1)",
    "`C()",
    "`C(1, 2)",
    "`C",
    "`D(3)",
    "`D(3,)",
    "`D(, )",
    "`D(.x(1), y)",
    "`E(foo, bar)",
    "`E(foo)",
    "`S(hello world)",
    "`S(\"q\")",
    "`S(a, b)",
    "`Q(z)",
    "`M(x = 1)",
    "`CRLF(y)",
    "`R",
    "`RR",
    "`P(1)",
    "`T",
    "`EMPTY()",
    "`EMPTY",
    "`N(`B)",
    "`G(1, 2, 3, 4)",
    "`G((1, 2), {3, 4}, [5, 6], \"7, 8\")",
    "`W(1)",
    "`K(2)",
    "`K2(3)",
    "`DEF()",
    "`DEF(,)",
    "`PASTE(p)",
    "`PASTE2",
    "`PASTE3",
    "`STR2(y)",
    "`STR3",
    "`DIR",
    "`DEFINE",
    "`UNDEF",
    "`X",
    "`LINE",
    "`TWICE(z)",
    "`MOD(top)",
    "`TAIL",
    "`C(",
    "`C((1)",
    "`C(1))",
    "`C(\"str\", ",
    "`C(/* comment */ 1)",
    "`C(// comment\n1)",
    "`C(`C(`C(1)))",
    "`C(\n)",
    "`UNDEFINED",
    "`UNDEFINED(1)",
    "``",
    "`\"",
    "`\\`\"",
    "`",
    "`1",
    "` A",
];

const ATTRIBUTES: &[&str] = &[
    "(* full_case *)",
    "(* a = 1, b *)",
    "(* keep = \"true\" *)",
    "(*",
    "*)",
    "(**)",
    "(* (* nested *) *)",
    "(* x = 1 + *)",
    "(* *)",
    "( * )",
    "@( * )",
];

const SNIPPETS: &[&str] = &[
    "module m;",
    "module m(input logic a, output logic b);",
    "module m #(parameter W = 8) (input [W-1:0] d);",
    "module m(a, b); input a; output b;",
    "assign y = a ? b : c;",
    "always_ff @(posedge clk or negedge rst_n) begin",
    "always @(*) begin",
    "if (a) b <= 1; else b <= 0;",
    "case (sel) 2'b00: y = a; default: y = b; endcase",
    "logic [7:0] mem [0:15];",
    "typedef struct packed { logic a; bit [3:0] b; } t;",
    "typedef enum logic [1:0] {A, B = 2'd2, C} e;",
    "function automatic int f(int x); return x + 1; endfunction",
    "task t; endtask",
    "generate for (genvar i = 0; i < 4; i++) begin : g end endgenerate",
    "m u0 (.a(a), .b(), .*);",
    "m #(.W(4)) u1 (a, b);",
    "initial $display(\"%d\", a);",
    "interface i; modport mp (input a); endinterface",
    "package p; endpackage",
    "import p::*;",
    "class c; endclass",
    "assert property (@(posedge clk) a |-> ##1 b);",
    "covergroup cg; endgroup",
    "y = {a, {2{b}}};",
    "y = '{default: 0};",
    "y = {<<8{a}};",
    "y = a inside {[0:3], 5};",
    "specify (a => b) = 1; endspecify",
    "primitive p(out, a); output out; input a; table 0 : 1; endtable endprimitive",
    "wire #1 w;",
    "and #(1, 2) g1 (o, a, b);",
    "x[3+:2]",
    "x[i-:2]",
    "a.b.c",
    "$unit::x",
    "int'(x)",
    "signed'(x)",
    "8'(x)",
    "unique case (x) inside 1: ; endcase",
    "fork join_none",
    "begin : blk end : blk",
    "timeunit 1ns / 1ps;",
    "parameter type T = logic;",
    "localparam int P [2] = '{1, 2};",
    "8 'h ff",
    "8' hff",
];

const ODD: &[&str] = &[
    "\t",
    "\r",
    "\r\n",
    "\x0b",
    "\x0c",
    "\\\n",
    "\\\r\n",
    "\0",
    "\x01",
    "\x7f",
    "\u{e9}",
    "\u{65e5}\u{672c}",
    "\u{feff}",
    "\u{fffd}",
    "\u{10348}",
    "\u{200b}",
    "\u{85}",
    "\u{2028}",
    "\\\u{e9}",
    "`\u{e9}",
    "$\u{e9}",
    "'\u{e9}",
    "8'h\u{e9}",
    "\"\u{e9}\"",
    "// \u{e9}",
    "/* \u{65e5} */",
];

const SEPARATORS: &[&str] = &[
    "", " ", "  ", "\t", "\n", "\r\n", "\r", "\x0b", "\x0c", "\\\n", "\\\r\n", " \\\n", "\n\n",
    "\t\r\n",
];

const CONDITIONS: &[&str] = &[
    "A",
    "B",
    "X",
    "UNDEFINED",
    "(A && B)",
    "(!A || B)",
    "(A -> B)",
    "(A <-> UNDEFINED)",
    "((A))",
    "(A &&)",
    "(",
    "",
    "`A",
    "1",
];

const BYTES: &[u8] = b"`\"\\/*()[]{}'#;:,.=<>!?@$_ \t\r\n019abdhosxzABDHOSXZ";

/// Prefix, opener and closer of constructs that nest.
const NESTS: &[(&str, &str, &str)] = &[
    ("assign a = ", "(", ")"),
    ("assign a = ", "{", "}"),
    ("assign a = ", "'{", "}"),
    ("assign a = b", "[b", "]"),
    ("assign a = ", "~", ""),
    ("assign a = ", "b ? ", " : c"),
    ("assign a = ", "f(", ")"),
    ("assign a = ", "int'(", ")"),
    ("initial ", "begin ", "end "),
    ("initial ", "fork ", "join "),
    ("initial ", "if (a) ", ""),
    ("initial ", "#1 ", ""),
    ("initial ", "case (a) 1: ", "endcase "),
    ("typedef ", "struct packed { ", "} s; "),
    ("", "module m; ", "endmodule "),
    ("", "(* a = (", ") *)"),
    ("", "`ifdef A\n", "`endif\n"),
    ("`define C(x) x\n", "`C(", ")"),
];

// Within the parser's nesting limit, together with the enclosing constructs.
const DEPTH: usize = 256;

// Far beyond the parser's nesting limit.
const TOO_DEEP: usize = 100_000;

fn vocabulary() -> Vec<Vec<&'static str>> {
    let words = [KEYWORDS, IDENTS, OPERATORS, LITERALS].map(|w| w.split_whitespace().collect());
    let lists = [
        STRINGS, COMMENTS, DIRECTIVES, DEFINES, USES, ATTRIBUTES, SNIPPETS, ODD,
    ];
    words.into_iter().chain(lists.map(<[_]>::to_vec)).collect()
}

fn fragment() -> impl Strategy<Value = String> {
    prop_oneof![
        12 => prop::sample::select(vocabulary())
            .prop_flat_map(prop::sample::select)
            .prop_map(str::to_string),
        1 => prop::collection::vec(any::<char>(), 1..4).prop_map(String::from_iter),
    ]
}

fn separator() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        6 => Just(" "),
        2 => Just("\n"),
        3 => prop::sample::select(SEPARATORS),
    ]
}

fn join(parts: Vec<(String, &str)>) -> String {
    let mut out = String::new();
    for (text, sep) in parts {
        out.push_str(&text);
        out.push_str(sep);
    }
    out
}

fn soup() -> impl Strategy<Value = String> {
    prop::collection::vec((fragment(), separator()), 0..64).prop_map(join)
}

fn conditional() -> impl Strategy<Value = String> {
    fragment().prop_recursive(4, 48, 6, |inner| {
        let block =
            move || prop::collection::vec((inner.clone(), separator()), 0..6).prop_map(join);
        (
            prop::sample::select(&["`ifdef", "`ifndef"][..]),
            prop::sample::select(CONDITIONS),
            block(),
            prop::collection::vec((prop::sample::select(CONDITIONS), block()), 0..3),
            prop::option::of(block()),
        )
            .prop_map(|(open, cond, body, elsifs, other)| {
                let mut s = format!("\n{open} {cond}\n{body}");
                for (cond, body) in elsifs {
                    s = format!("{s}\n`elsif {cond}\n{body}");
                }
                if let Some(body) = other {
                    s = format!("{s}\n`else\n{body}");
                }
                format!("{s}\n`endif\n")
            })
    })
}

fn macro_program() -> impl Strategy<Value = String> {
    let item = prop_oneof![
        2 => prop::sample::select(USES).prop_map(str::to_string),
        3 => conditional(),
    ];
    (
        prop::collection::vec(prop::sample::select(DEFINES), 0..8),
        prop::collection::vec((item, separator()), 0..24),
    )
        .prop_map(|(defines, body)| format!("{}{}", defines.concat(), join(body)))
}

fn noisy_bytes() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(
        prop_oneof![1 => any::<u8>(), 2 => prop::sample::select(BYTES)],
        0..512,
    )
}

/// Checks the round-trips of every stage and returns everything the stages
/// produced, for comparing runs.
fn run(src: &str) -> String {
    let mut db = SourceDb::new();
    let file = db.add("t.sv", src);

    let lexed = lex(db.file(file).text(), file, KeywordVersion::default());
    let lexed_text: String = lexed.tokens.iter().map(|t| db.text(t.span)).collect();
    assert_eq!(
        lexed_text, src,
        "lexed tokens do not concatenate to the input"
    );

    let pp = preprocess(&mut db, file, &Options::default());
    assert_eq!(
        pp.original_text(&db, file),
        src,
        "preprocessed stream does not rebuild the input"
    );
    let stream: String = pp.tokens.iter().map(|t| db.text(t.span)).collect();

    let mut out = format!(
        "{:?}\n{:?}\n{:?}\n{:?}\n{:?}\n{:?}\n",
        lexed.tokens, lexed.diagnostics, pp.tokens, pp.expansions, pp.events, pp.diagnostics
    );
    for strict in [false, true] {
        let mut options = ParseOptions::default();
        options.strict = strict;
        let tree = parse(&db, &pp, &options);
        assert_eq!(
            tree.original_text(&pp, file),
            src,
            "syntax tree does not rebuild the input (strict: {strict})"
        );
        assert_eq!(
            tree.syntax().to_string(),
            stream,
            "syntax tree text differs from the token stream (strict: {strict})"
        );
        out = format!("{out}{:#?}\n{:?}\n", tree.syntax(), tree.diagnostics);
    }
    out
}

fn check(src: &str) {
    let first = run(src);
    assert!(first == run(src), "output differs between two runs");
}

/// Checks the round-trips of the parse, without the tree dump of `run`,
/// whose size grows with depth times length.
fn parse_lossless(src: &str) -> Parse {
    let mut db = SourceDb::new();
    let file = db.add("t.sv", src);
    let pp = preprocess(&mut db, file, &Options::default());
    let stream: String = pp.tokens.iter().map(|t| db.text(t.span)).collect();
    let tree = parse(&db, &pp, &ParseOptions::default());
    assert_eq!(tree.original_text(&pp, file), src);
    assert_eq!(tree.syntax().to_string(), stream);
    tree
}

fn codes(tree: &Parse) -> Vec<&'static str> {
    tree.diagnostics.iter().map(|d| d.code.as_str()).collect()
}

#[test]
fn every_fragment() {
    let all = vocabulary().concat();
    for fragment in &all {
        check(fragment);
    }
    check(&all.join(" "));
    check(&all.join("\n"));
    check(&all.concat());
}

#[test]
fn deep_nesting() {
    for (prefix, open, close) in NESTS {
        let opens = open.repeat(DEPTH);
        check(&format!("{prefix}{opens}b{};\n", close.repeat(DEPTH)));
        check(&format!("{prefix}{opens}b"));
    }
}

#[test]
fn nesting_beyond_limit() {
    for (prefix, open, close) in NESTS {
        let opens = open.repeat(5000);
        parse_lossless(&format!("{prefix}{opens}b{};\n", close.repeat(5000)));
        parse_lossless(&format!("{prefix}{opens}b"));
    }
    let nests = [
        ("assign a = ", "(", "b", ")", ";"),
        ("always ", "begin ", "x = 1;", " end", ""),
    ];
    for (prefix, open, inner, close, end) in nests {
        let opens = open.repeat(TOO_DEEP);
        let nested = format!("{prefix}{opens}{inner}{}{end}", close.repeat(TOO_DEEP));
        let tree = parse_lossless(&format!("module m;\n{nested}\nassign c = d;\nendmodule\n"));
        assert_eq!(codes(&tree), ["E-NESTING-DEPTH"], "{prefix}{open}");
        let last_assign = tree
            .syntax()
            .descendants()
            .filter(|n| n.kind() == SyntaxKind::ContinuousAssign)
            .last()
            .map(|n| node_text(&n));
        assert_eq!(last_assign.as_deref(), Some("assign c = d;"));
        let tree = parse_lossless(&format!("{prefix}{opens}"));
        assert!(codes(&tree).contains(&"E-NESTING-DEPTH"), "{prefix}{open}");
    }
}

#[test]
fn doubling_macros_stop_at_the_size_limit() {
    let bodies = ["`\"x x`\"", "x``x", "x x"];
    for body in bodies {
        let nest = 48;
        let src = format!(
            "`define D(x) {body}\nwire {}a{};\nwire after;\n",
            "`D(".repeat(nest),
            ")".repeat(nest)
        );
        let mut db = SourceDb::new();
        let file = db.add("t.sv", src.as_str());
        let pp = preprocess(&mut db, file, &Options::default());
        assert_eq!(pp.original_text(&db, file), src);
        let budget = pp
            .diagnostics
            .iter()
            .filter(|d| d.code.as_str() == "E-MACRO-RECURSION")
            .count();
        assert_eq!(budget, 1, "{body}");
        let stream: String = pp.tokens.iter().map(|t| db.text(t.span)).collect();
        assert!(stream.len() < 1 << 26, "{body}");
        assert!(stream.ends_with("wire after;\n"), "{body}");
    }
}

#[test]
fn many_ordinary_macro_uses_fit_the_budget() {
    let mut src = String::from("`define FF(q, d) always_ff @(posedge clk) q <= d;\nmodule m;\n");
    for i in 0..80_000 {
        src.push_str(&format!(
            "  `FF(q[{i}], d[{i}])\n  wire w{i} = `__LINE__;\n"
        ));
    }
    src.push_str("endmodule\n");
    let mut db = SourceDb::new();
    let file = db.add("t.sv", src.as_str());
    let pp = preprocess(&mut db, file, &Options::default());
    assert!(pp.diagnostics.is_empty(), "{:?}", pp.diagnostics.first());
    let stream: String = pp.tokens.iter().map(|t| db.text(t.span)).collect();
    assert!(stream.contains("q[79999] <= d[79999];"));
    assert!(stream.contains("`__LINE__160002;"));
}

#[test]
fn lexer_errors_held_in_macro_arguments() {
    let mut src = String::from("`define M(a) a\n");
    for _ in 0..2_000 {
        src.push_str("`M(`ifdef X \u{0} `endif)\n");
    }
    src.push_str("`define X\n");
    for _ in 0..1_000 {
        src.push_str("`M(`ifdef X \u{0} `endif)\n");
    }
    for i in 0..50_000 {
        src.push_str(&format!("wire w{i};\n"));
    }
    let mut db = SourceDb::new();
    let file = db.add("t.sv", src.as_str());
    let pp = preprocess(&mut db, file, &Options::default());
    let unexpected = pp
        .diagnostics
        .iter()
        .filter(|d| d.code.as_str() == "E-UNEXPECTED-CHAR")
        .count();
    assert_eq!(unexpected, 1_000);
    assert_eq!(pp.diagnostics.len(), 1_000, "{:?}", pp.diagnostics.first());
}

#[test]
fn conditional_chain_within_limit() {
    let conditions = "b ? c : ".repeat(300);
    let tree = parse_lossless(&format!("module m; assign a = {conditions}d; endmodule\n"));
    assert!(tree.diagnostics.is_empty(), "{:?}", tree.diagnostics);
}

proptest! {
    #[test]
    fn fragment_soup(src in soup()) {
        check(&src);
    }

    #[test]
    fn macros_and_conditionals(src in macro_program()) {
        check(&src);
    }

    #[test]
    fn random_bytes(bytes in noisy_bytes()) {
        check(&String::from_utf8_lossy(&bytes));
    }
}
