// SPDX-License-Identifier: Apache-2.0
//! Every kind of item and statement is in the dataflow, gives a diagnostic,
//! or is listed here with the reason why it does neither.

use std::collections::BTreeSet;

use verilox_analysis::signal_name;
use verilox_elab::{ParamValue, SignalId};
use verilox_hir::internal::{library, Input};
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, Options, ParseOptions, SyntaxKind, SyntaxNode};
use verilox_testkit::{discover, Stage};
use SyntaxKind::*;

enum Outcome {
    /// Some driver of `top.q` has this text.
    Drives(&'static str),
    /// This diagnostic is given.
    Says(&'static str),
    /// Neither, for this reason.
    Silent(&'static str),
}
use Outcome::*;

const KINDS: &[(SyntaxKind, &str, Outcome)] = &[
    (
        ParamDecl,
        "localparam P = 1; assign q = a & P;",
        Drives("top.a & 1"),
    ),
    (PortDecl, "assign q = a;", Drives("top.a")),
    (DataDecl, "logic x = 1; assign q = x;", Drives("top.x")),
    (NetDecl, "wire x = a; assign q = x;", Drives("top.x")),
    (
        TypedefDecl,
        "typedef logic t; t x; assign q = x;",
        Drives("top.x"),
    ),
    (
        NettypeDecl,
        "nettype logic t; t x; assign q = x;",
        Drives("top.x"),
    ),
    (
        ImportDecl,
        "import pk::*; assign q = a ^ K;",
        Drives("top.a ^ 1'b1"),
    ),
    (ExportDecl, "assign q = pk::K;", Drives("1'b1")),
    (
        GenvarDecl,
        "genvar i; for (i = 0; i < 1; i++) assign q = a;",
        Drives("top.a"),
    ),
    (ContinuousAssign, "assign q = a;", Drives("top.a")),
    (AlwaysConstruct, "always_comb q = a;", Drives("top.a")),
    (InitialConstruct, "initial q = 1'b1;", Drives("1'b1")),
    (FinalConstruct, "final q = 1'b1;", Says("N-NONSYNTH")),
    (
        GenerateRegion,
        "generate assign q = a; endgenerate",
        Drives("top.a"),
    ),
    (
        LoopGenerate,
        "for (genvar i = 0; i < 1; i++) assign q = a;",
        Drives("top.a"),
    ),
    (IfGenerate, "if (1) assign q = a;", Drives("top.a")),
    (
        CaseGenerate,
        "case (1) 1: assign q = a; endcase",
        Drives("top.a"),
    ),
    (
        GenerateBlock,
        "if (1) begin assign q = a; end",
        Drives("top.a"),
    ),
    (Instantiation, "child c (.o(q), .i(a));", Drives("top.c.o")),
    (GateInstantiation, "and (q, a, b);", Drives("top.a & top.b")),
    (NetAlias, "alias q = a;", Drives("top.a")),
    (
        FunctionDecl,
        "function f(input x); return x; endfunction assign q = f(a);",
        Drives("top.a"),
    ),
    (
        TaskDecl,
        "task t; q = a; endtask always_comb t();",
        Drives("top.a"),
    ),
    (LetDecl, "let l(x) = x; assign q = l(a);", Drives("top.a")),
    (
        DefparamDecl,
        "defparam c.P = 0; child c (.o(q), .i(a));",
        Says("W-DEFPARAM"),
    ),
    (
        ModportDecl,
        "ifc i (); assign i.s = a; assign q = i.s;",
        Drives("top.i.s"),
    ),
    (
        TimeunitDecl,
        "timeunit 1ns; assign q = a;",
        Silent("only simulation has time"),
    ),
    (SpecifyBlock, "specify endspecify", Says("N-NONSYNTH")),
    (
        VerifSkip,
        "assert property (@(posedge clk) a);",
        Says("W-VERIF-SKIP"),
    ),
    (SeqBlock, "always_comb begin q = a; end", Drives("top.a")),
    (ParBlock, "always_comb fork q = a; join", Drives("top.a")),
    (
        IfStmt,
        "always_comb if (a) q = b; else q = 0;",
        Drives("top.a ?"),
    ),
    (
        CaseStmt,
        "always_comb case (a) 1: q = b; default: q = 0; endcase",
        Drives("== "),
    ),
    (
        ForStmt,
        "always_comb for (int i = 0; i < 1; i++) q = a;",
        Drives("top.a"),
    ),
    (
        WhileStmt,
        "always_comb begin q = 0; while (a) q = b; end",
        Says("W-LOOP-UNROLL"),
    ),
    (
        DoWhileStmt,
        "always_comb do q = b; while (a);",
        Says("W-LOOP-UNROLL"),
    ),
    (RepeatStmt, "always_comb repeat (1) q = a;", Drives("top.a")),
    (
        ForeverStmt,
        "always_comb forever q = a;",
        Says("W-LOOP-UNROLL"),
    ),
    (
        ForeachStmt,
        "logic [1:0] v; always_comb foreach (v[i]) q = a;",
        Drives("top.a"),
    ),
    (
        ReturnStmt,
        "function f(input x); return x; endfunction assign q = f(a);",
        Drives("top.a"),
    ),
    (
        BreakStmt,
        "always_comb for (int i = 0; i < 2; i++) begin q = a; break; end",
        Drives("top.a"),
    ),
    (
        ContinueStmt,
        "always_comb for (int i = 0; i < 2; i++) begin q = a; continue; end",
        Drives("top.a"),
    ),
    (AssignStmt, "always_comb q = a;", Drives("top.a")),
    (
        ExprStmt,
        "function void f(output x); x = a; endfunction always_comb f(q);",
        Drives("top.a"),
    ),
    (TimingStmt, "always @(posedge clk) q <= a;", Drives("top.a")),
    (
        WaitStmt,
        "always begin q = a; wait (b); end",
        Says("W-UNFOLLOWED"),
    ),
    (
        DisableStmt,
        "always_comb begin : x q = a; disable x; q = b; end",
        Drives("top.a"),
    ),
    (
        NullStmt,
        "always_comb begin ; q = a; end",
        Silent("it does nothing"),
    ),
    (LabeledStmt, "always_comb l: q = a;", Drives("top.a")),
    (
        EventTriggerStmt,
        "event e; always @(posedge clk) -> e;",
        Says("W-UNFOLLOWED"),
    ),
    (
        ProcAssignStmt,
        "always_comb force q = a;",
        Says("W-UNFOLLOWED"),
    ),
];

/// Clauses and forms that are easy to parse and then forget.
const FORMS: &[(&str, Outcome)] = &[
    (
        "always @(posedge clk iff b) q <= a;",
        Drives("top.b ? top.a : hold"),
    ),
    (
        "always @(posedge clk iff b or negedge b) q <= a;",
        Says("W-UNFOLLOWED"),
    ),
    ("always begin @(posedge clk) q <= a; end", Drives("top.a")),
    (
        "always @(posedge clk) begin q <= a; @(posedge clk); q <= b; end",
        Says("W-UNFOLLOWED"),
    ),
    ("always_comb release q;", Says("W-UNFOLLOWED")),
    ("always_comb assign q = a;", Says("W-UNFOLLOWED")),
    ("always_comb deassign q;", Says("W-UNFOLLOWED")),
    ("pullup (q);", Drives("1'b1")),
    ("pulldown (q);", Drives("1'b0")),
    (
        "pullup (q); bufif1 (q, a, b);",
        Drives("top.b ? 1'bz : 1'b1"),
    ),
    (
        "assign (strong0, weak1) q = a; bufif1 (q, b, clk);",
        Says("W-UNFOLLOWED"),
    ),
    ("tran (q, a);", Drives("top.a")),
    ("tranif1 (q, a, b);", Says("W-UNFOLLOWED")),
    ("rtran (q, a);", Drives("top.a")),
    ("nmos (q, a, b);", Drives("top.b ? top.a : 1'bz")),
    ("rpmos (q, a, b);", Drives("top.b ? 1'bz : top.a")),
    (
        "cmos (q, a, b, clk);",
        Drives("(top.b || !top.clk) ? top.a : 1'bz"),
    ),
    ("notif0 (q, a, b);", Drives("~top.a")),
    ("prim p (q, a, b);", Drives("top.a & top.b")),
    (
        "wire [2:0] x; and g[2:0] (x, {a, b}, a);",
        Says("W-PORT-WIDTH"),
    ),
    (
        "wire [2:0] x; prim p[2:0] (x, {a, b}, a);",
        Says("W-PORT-WIDTH"),
    ),
    ("odd p (q, a, b);", Says("W-UNFOLLOWED")),
    ("tri1 x; assign q = x;", Drives("top.x")),
    ("tri0 x; bufif1 (x, a, b); assign q = x;", Drives("top.x")),
    (
        "trireg x; bufif1 (x, a, b); assign q = x;",
        Says("W-UNFOLLOWED"),
    ),
    (
        "wire x; assign x = a; assign x = b; assign q = x;",
        Says("W-MULTI-DRIVER"),
    ),
    ("supply1 x; assign q = x;", Drives("top.x")),
    (
        "for (genvar i = 0; i < 4; i = i * 2) assign q = a;",
        Says("E-GENVAR-REPEAT"),
    ),
    ("always_comb if (a) q = b;", Says("W-LATCH-INFERRED")),
];

enum Constant {
    Is(i64),
    /// This diagnostic is given.
    Reports(&'static str),
}

/// Kinds of expressions as the value of a `localparam int`.
const CONSTANTS: &[(SyntaxKind, &str, Constant)] = &[
    (LiteralExpr, "5", Constant::Is(5)),
    (LiteralExpr, "10ns", Constant::Reports("W-CONST-UNKNOWN")),
    (NameExpr, "pk::K", Constant::Is(1)),
    (NameExpr, "a", Constant::Reports("E-NOT-CONST")),
    (NameExpr, "nowhere", Constant::Reports("E-UNDECLARED")),
    (NameExpr, "pk::nowhere", Constant::Reports("E-UNDECLARED")),
    (NameExpr, "nowhere::K", Constant::Reports("E-UNDECLARED")),
    (MemberExpr, "pk::S.lo", Constant::Is(3)),
    (MemberExpr, "c.P", Constant::Reports("W-CONST-UNKNOWN")),
    (SelectExpr, "pk::T[1]", Constant::Is(8)),
    (SelectExpr, "pk::K[0:0]", Constant::Is(1)),
    (SelectExpr, "a[0]", Constant::Reports("E-NOT-CONST")),
    (CallExpr, "pk::twice(4)", Constant::Is(8)),
    (
        CallExpr,
        "pk::noise(4)",
        Constant::Reports("W-CONST-UNKNOWN"),
    ),
    (CallExpr, "nowhere(4)", Constant::Reports("E-UNDECLARED")),
    (CallExpr, "pk::T.sum()", Constant::Is(15)),
    (
        CallExpr,
        "pk::T.size()",
        Constant::Reports("W-CONST-UNKNOWN"),
    ),
    (CallExpr, "pk::NAME.len()", Constant::Is(4)),
    (SystemCallExpr, "$clog2(9)", Constant::Is(4)),
    (SystemCallExpr, "$ceil(7 / 2.0)", Constant::Is(4)),
    (
        SystemCallExpr,
        "$urandom",
        Constant::Reports("W-CONST-UNKNOWN"),
    ),
    (SystemCallExpr, "$bits(a)", Constant::Is(1)),
    (
        SystemCallExpr,
        "$bits(nowhere)",
        Constant::Reports("E-UNDECLARED"),
    ),
    (ParenExpr, "(5)", Constant::Is(5)),
    (MinTypMaxExpr, "(1:2:3)", Constant::Is(2)),
    (UnaryExpr, "-5", Constant::Is(-5)),
    (UnaryExpr, "!0.5", Constant::Is(0)),
    (BinaryExpr, "2 + 3", Constant::Is(5)),
    (BinaryExpr, "0.5 < 2", Constant::Is(1)),
    (BinaryExpr, "5.5 % 2", Constant::Reports("W-CONST-UNKNOWN")),
    (ConditionalExpr, "1 ? 2 : 3", Constant::Is(2)),
    (ConditionalExpr, "1 ? 2 : a", Constant::Is(2)),
    (InsideExpr, "2 inside {pk::T, [1:3]}", Constant::Is(1)),
    (RangeExpr, "2.5 inside {[1:3]}", Constant::Is(1)),
    (ConcatExpr, "{2'd1, 2'd2}", Constant::Is(6)),
    (ReplicationExpr, "{2{2'd1}}", Constant::Is(5)),
    (
        ReplicationExpr,
        "{a{1'b1}}",
        Constant::Reports("E-NOT-CONST"),
    ),
    (
        ReplicationExpr,
        "{0{1'b1}}",
        Constant::Reports("E-REPLICATION-COUNT"),
    ),
    (
        StreamingExpr,
        "{<<8{32'h01020304}}",
        Constant::Is(0x0403_0201),
    ),
    (
        StreamingExpr,
        "{<<a{32'd1}}",
        Constant::Reports("E-NOT-CONST"),
    ),
    (CastExpr, "4'(18)", Constant::Is(2)),
    (CastExpr, "real'(5) / 2", Constant::Is(3)),
    (CastExpr, "a'(18)", Constant::Reports("E-NOT-CONST")),
    (TypeRefExpr, "type(pk::K) == type(bit)", Constant::Is(1)),
    (
        TaggedExpr,
        "tagged Yes 1",
        Constant::Reports("W-CONST-UNKNOWN"),
    ),
    (IncDecExpr, "a++", Constant::Reports("E-NOT-CONST")),
    (AssignExpr, "(a = 1)", Constant::Reports("E-NOT-CONST")),
    (NewExpr, "new", Constant::Reports("W-CONST-UNKNOWN")),
];

const AROUND: &str = "
package pk; localparam bit K = 1; export *::*;
  localparam struct packed {logic hi; logic [2:0] lo;} S = 3;
  localparam int T [2] = '{7, 8};
  localparam string NAME = \"name\";
  function int twice(int x); return 2 * x; endfunction
  function int noise(int x); return x + $random; endfunction
endpackage
interface ifc; logic s; modport m (input s); endinterface
module child #(parameter P = 1) (output logic o, input logic i); assign o = i; endmodule
primitive prim (y, a, b); output y; input a, b;
  table 1 1 : 1; 0 ? : 0; ? 0 : 0; endtable
endprimitive
primitive odd (y, a, b); output y; reg y; input a, b;
  table r ? : 0 : 1; r ? : 1 : 0; ? r : ? : 0; endtable
endprimitive
module old (i, o); input i; output o; assign o = i; endmodule
";

struct Result {
    tree: SyntaxNode,
    drivers: Vec<String>,
    codes: Vec<String>,
    /// The value of the parameter `X`.
    x: Option<i64>,
}

fn run(body: &str) -> Result {
    run_text(format!(
        "{AROUND}module top (input logic clk, a, b, output q);\n  {body}\nendmodule\n"
    ))
}

fn run_text(text: String) -> Result {
    let mut db = SourceDb::new();
    let file = db.add("top.sv".to_string(), text);
    let pp = preprocess(&mut db, file, &Options::default());
    let tree = parse(&db, &pp, &ParseOptions::default());
    let input = Input {
        file,
        pp: &pp,
        parse: &tree,
        library: false,
    };
    let lib = library(&[input]);
    let mut options = verilox_elab::Options::default();
    options.tops = vec!["top".into()];
    let design = verilox_elab::elaborate(&lib, &options);
    let df = verilox_analysis::analyze(&design);
    let top = design.tops[0];
    let signals = design[top].signals.iter().enumerate();
    let drivers = signals
        .filter(|(_, s)| s.name == "q")
        .flat_map(|(q, _)| df.drivers_of(SignalId::new(top, q)))
        .map(|d| {
            d.value
                .text(&|s, lsb, width| signal_name(&design, s, lsb, width))
        })
        .collect();
    let codes = [&tree.diagnostics, &design.diagnostics, &df.diagnostics]
        .into_iter()
        .flatten()
        .map(|d| d.code.as_str().to_string())
        .collect();
    let x = design[top].params.iter().find(|p| p.name == "X");
    let x = x.and_then(|p| match &p.value {
        ParamValue::Value(v, _) => v.as_i64(),
        _ => None,
    });
    Result {
        tree: tree.syntax(),
        drivers,
        codes,
        x,
    }
}

fn wrong(body: &str, outcome: &Outcome, r: &Result) -> Option<String> {
    let ok = match outcome {
        Drives(text) => r.drivers.iter().any(|d| d.contains(text)),
        Says(code) => r.codes.iter().any(|c| c == code),
        Silent(reason) => !reason.is_empty(),
    };
    let parsed = !r.codes.iter().any(|c| c == "E-EXPECTED-TOKEN");
    (!ok || !parsed).then(|| format!("{body}\n    drivers {:?}, codes {:?}", r.drivers, r.codes))
}

#[test]
fn every_kind_has_an_effect_or_a_diagnostic() {
    let mut failures = Vec::new();
    for (kind, body, outcome) in KINDS {
        let r = run(body);
        assert!(
            r.tree.descendants().any(|n| n.kind() == *kind),
            "no {kind:?} in: {body}"
        );
        failures.extend(wrong(body, outcome, &r));
    }
    for (body, outcome) in FORMS {
        failures.extend(wrong(body, outcome, &run(body)));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_constant_has_a_value_or_a_diagnostic() {
    let mut failures = Vec::new();
    for (kind, text, outcome) in CONSTANTS {
        let r = run(&format!(
            "localparam int X = {text}; child c (.o(q), .i(a));"
        ));
        let value = r.tree.descendants().find(|n| {
            n.kind() == ParamAssign && n.children().any(|c| c.kind() == *kind || is_in(&c, *kind))
        });
        assert!(value.is_some(), "no {kind:?} in: {text}");
        let codes: Vec<&String> = r.codes.iter().filter(|c| !c.starts_with("N-")).collect();
        let ok = match outcome {
            Constant::Is(v) => r.x == Some(*v) && codes.is_empty(),
            Constant::Reports(code) => codes == [code],
        };
        if !ok {
            failures.push(format!("{text}: {:?}, codes {codes:?}", r.x));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn names_of_skipped_code_are_no_errors() {
    let text = "package p;
  class item; int id; endclass
endpackage
program check (input logic a);
endprogram
module top (input logic a, output logic q);
  import p::item;
  class \\a.b ; endclass
  class base; endclass
  item i;
  p::item j;
  \\a.b k;
  base b;
  initial begin
    i = new;
    b = base::new;
  end
  check c (.a);
  assign q = a;
endmodule
";
    let r = run_text(text.to_string());
    assert_eq!(r.drivers, ["top.a"]);
    assert!(r.codes.iter().any(|c| c == "W-VERIF-SKIP"));
    let errors: Vec<&String> = r.codes.iter().filter(|c| c.starts_with("E-")).collect();
    assert!(errors.is_empty(), "{errors:?}");
}

fn is_in(n: &SyntaxNode, kind: SyntaxKind) -> bool {
    n.descendants().any(|d| d.kind() == kind)
}

fn holds_items(k: SyntaxKind) -> bool {
    matches!(
        k,
        ModuleDecl | InterfaceDecl | PackageDecl | GenerateRegion | GenerateBlock
    )
}

fn is_statement(n: &SyntaxNode) -> bool {
    let name = format!("{:?}", n.kind());
    name.ends_with("Stmt") || matches!(n.kind(), SeqBlock | ParBlock)
}

#[test]
fn every_kind_in_the_fixtures_is_listed() {
    let mut kinds: BTreeSet<SyntaxKind> = BTreeSet::new();
    for fixture in Stage::ALL.iter().flat_map(|s| discover(*s).0) {
        let mut db = SourceDb::new();
        let file = db.add(fixture.name.clone(), fixture.source.clone());
        let pp = preprocess(&mut db, file, &Options::default());
        let tree = parse(&db, &pp, &ParseOptions::default()).syntax();
        for n in tree.descendants() {
            let item = n.parent().is_some_and(|p| holds_items(p.kind()));
            if item || is_statement(&n) {
                kinds.insert(n.kind());
            }
        }
    }
    let parts = [
        Name,
        EndLabel,
        Attribute,
        Error,
        ParamPortList,
        PortList,
        NonAnsiPortList,
    ];
    let listed = |k: &SyntaxKind| parts.contains(k) || KINDS.iter().any(|(x, ..)| x == k);
    let missing: Vec<_> = kinds.iter().filter(|k| !listed(k)).collect();
    assert!(missing.is_empty(), "not in KINDS: {missing:?}");
}
