// SPDX-License-Identifier: Apache-2.0
//! Long inputs stay within time and stack: a flat chain of operators builds
//! a tree as deep as the chain is long.

use std::collections::HashSet;

use verilox_analysis::{Node, NodeRef, SignalBits};
use verilox_hir::internal::{library, Input};
use verilox_span::SourceDb;
use verilox_syntax::{parse, preprocess, Options, ParseOptions};

/// Stack the CLI gives its worker thread.
const STACK: usize = 1 << 30;

fn run_chain(n: usize) {
    let terms: Vec<String> = (0..n).map(|i| format!("a[{}]", i % 8)).collect();
    let text = format!(
        "module top (input logic [7:0] a, output logic [31:0] y);\n  assign y = {};\nendmodule\n",
        terms.join(" + ")
    );
    let mut db = SourceDb::new();
    let file = db.add("chain.sv".to_string(), text);
    let pp = preprocess(&mut db, file, &Options::default());
    let tree = parse(&db, &pp, &ParseOptions::default());
    assert!(tree.diagnostics.is_empty(), "{:?}", tree.diagnostics);
    let lib = library(&[Input {
        file,
        pp: &pp,
        parse: &tree,
        library: false,
    }]);
    let mut options = verilox_elab::Options::default();
    options.tops = vec!["top".into()];
    let design = verilox_elab::elaborate(&lib, &options);
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let df = verilox_analysis::analyze(&design);
    assert_eq!(
        df.drivers_of(verilox_elab::SignalId::new(design.tops[0], 1))
            .count(),
        1
    );
    assert!(!verilox_codegen::emit(&tree.syntax()).is_empty());
    assert!(!verilox_codegen::emit_elaborated(&design, &lib)
        .text
        .is_empty());
}

fn run_case_fsm(n: usize) {
    let arms: String = (0..n)
        .map(|i| format!("      {i}: if (go) state <= {};\n", (i + 1) % n))
        .collect();
    let text = format!(
        "module top (input logic clk, go, output logic [15:0] state);\n  always_ff @(posedge clk)\n    case (state)\n{arms}    endcase\nendmodule\n"
    );
    let mut db = SourceDb::new();
    let file = db.add("fsm.sv".to_string(), text);
    let pp = preprocess(&mut db, file, &Options::default());
    let tree = parse(&db, &pp, &ParseOptions::default());
    assert!(tree.diagnostics.is_empty(), "{:?}", tree.diagnostics);
    let lib = library(&[Input {
        file,
        pp: &pp,
        parse: &tree,
        library: false,
    }]);
    let design = verilox_elab::elaborate(&lib, &verilox_elab::Options::default());
    let df = verilox_analysis::analyze(&design);
    let fsms = verilox_analysis::state_machines(&design, &df);
    assert_eq!(fsms.len(), 1);
    assert_eq!(fsms[0].states.len(), n);
    assert_eq!(fsms[0].transitions.len(), n);
}

#[test]
fn many_declarations_in_one_module() {
    let n = 50_000;
    let mut text = String::from("module top (input logic a, output logic y);\n");
    for i in 0..n {
        text.push_str(&format!("  wire w{i};\n"));
    }
    text.push_str("  assign w0 = a;\n");
    for i in 1..n {
        text.push_str(&format!("  assign w{i} = ~w{};\n", i - 1));
    }
    text.push_str(&format!("  assign y = w{};\nendmodule\n", n - 1));
    let mut db = SourceDb::new();
    let file = db.add("wires.sv".to_string(), text);
    let pp = preprocess(&mut db, file, &Options::default());
    let tree = parse(&db, &pp, &ParseOptions::default());
    let lib = library(&[Input {
        file,
        pp: &pp,
        parse: &tree,
        library: false,
    }]);
    let design = verilox_elab::elaborate(&lib, &verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    assert_eq!(design[design.tops[0]].signals.len(), n + 2);
}

fn elaborate_text(text: String, options: verilox_elab::Options) -> verilox_elab::Design {
    let mut db = SourceDb::new();
    let file = db.add("limit.sv".to_string(), text);
    let pp = preprocess(&mut db, file, &Options::default());
    let tree = parse(&db, &pp, &ParseOptions::default());
    let lib = library(&[Input {
        file,
        pp: &pp,
        parse: &tree,
        library: false,
    }]);
    verilox_elab::elaborate(&lib, &options)
}

fn codes(design: &verilox_elab::Design) -> Vec<&'static str> {
    design.diagnostics.iter().map(|d| d.code.as_str()).collect()
}

#[test]
fn loops_that_signals_end_stay_bounded() {
    let text = |n: u32| {
        format!(
            "module top (input logic [{0}:0] d, output logic [15:0] y);
  always_comb begin
    int i;
    i = 0;
    while (i < {n} && !d[i]) i = i + 1;
    y = 16'(i);
  end
endmodule
",
            n - 1
        )
    };
    for (n, unrolls) in [(255, true), (4096, false)] {
        let design = elaborate_text(text(n), verilox_elab::Options::default());
        let df = verilox_analysis::analyze(&design);
        assert_eq!(df.diagnostics.is_empty(), unrolls, "{:?}", df.diagnostics);
        let sig = |i| verilox_elab::SignalId::new(design.tops[0], i);
        let sources = df.fan_in(sig(1)).signals;
        assert_eq!(sources.into_iter().collect::<Vec<_>>(), [sig(0)]);
    }
}

#[test]
fn nested_endless_loops_stay_bounded() {
    let text = "module top (input logic a, output logic y);
  always_comb begin
    int i, j, k;
    i = 0;
    while (1) begin
      j = 0;
      while (1) begin
        k = 0;
        forever begin k = k + 1; y = a; end
        j = j + 1;
      end
      i = i + 1;
    end
  end
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    let df = verilox_analysis::analyze(&design);
    assert_eq!(df.diagnostics.len(), 3, "{:?}", df.diagnostics);
}

#[test]
fn crc_loop_keeps_its_value() {
    let text = "module crc (input logic [31:0] d, output logic [31:0] y);
  always_comb begin
    y = 32'hFFFFFFFF;
    for (int i = 0; i < 32; i++)
      y = {y[30:0], 1'b0} ^ ((y[31] ^ d[i]) ? 32'h04C11DB7 : 32'h0);
  end
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let top = design.tops[0];
    let sig = |name: &str| {
        verilox_elab::SignalId::new(
            top,
            design[top]
                .signals
                .iter()
                .position(|s| s.name == name)
                .unwrap(),
        )
    };
    let df = verilox_analysis::analyze(&design);
    let sources = df.fan_in(sig("y")).signals;
    assert_eq!(sources.into_iter().collect::<Vec<_>>(), [sig("d")]);
    assert!(df.diagnostics.is_empty(), "{:?}", df.diagnostics);
    let mut unknown = false;
    let value = &df.drivers_of(sig("y")).next().unwrap().value;
    value.visit(&mut |n| unknown |= matches!(n, verilox_analysis::Node::Unknown(_)));
    assert!(!unknown);
}

fn dataflow_of(text: &str) -> (verilox_elab::Design, verilox_analysis::Dataflow) {
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let df = verilox_analysis::analyze(&design);
    (design, df)
}

#[test]
fn flip_flop_module_that_rotates_its_input_in_a_loop_is_followed() {
    let text = "
module rotate_ff (input logic clk, input logic [31:0] sel, input logic [7:0] d, output logic [7:0] q);
  logic [7:0] t;
  always_comb begin
    t = d;
    for (int i = 0; i < 32; i++) t = sel[i] ? {t[0], t[7:1]} : {t[6:0], t[7]};
  end
  always_ff @(posedge clk) q <= t;
endmodule
module top (input logic clk, input logic [31:0] sel, input logic [7:0] d, output logic [7:0] y);
  rotate_ff ff (.clk, .sel, .d, .q(y));
endmodule
";
    let (design, df) = dataflow_of(text);
    assert!(verilox_analysis::state_machines(&design, &df).is_empty());
    let nets = df.nets(&df.registers[0]);
    assert_eq!(nets, [SignalBits::find(&design, "top.y").unwrap()]);
}

#[test]
fn fixed_input_beside_a_shift_and_add_multiplier() {
    let text = "
module top (input logic test, en, input logic [31:0] a, b, output logic [63:0] p, output logic q);
  assign q = test;
  always_comb begin
    p = 0;
    for (int i = 31; i >= 0; i--) begin
      p = p << 1;
      if (en) if (b[i]) p = p + a;
    end
  end
endmodule
";
    let (design, df) = dataflow_of(text);
    let bits = |name| SignalBits::find(&design, name).unwrap();
    let fixed = verilox_const::LogicVec::from_u64(1, 0, false);
    let of = |name| df.with_constants(&[(bits(name), fixed.clone())]);
    let value = |df: &verilox_analysis::Dataflow| {
        df.drivers_of(bits("top.p").signal)
            .next()
            .unwrap()
            .value
            .clone()
    };
    assert_eq!(value(&of("top.test")), value(&df));
    assert!(
        matches!(&*value(&of("top.en")), verilox_analysis::Node::Const(v) if v.to_u64() == Some(0))
    );
}

#[test]
fn output_ports_connected_in_a_ring_end() {
    let (_, flow) = dataflow_of(
        "module leaf (input logic i, output wire o); assign o = i; endmodule
module top (input logic a, output wire y);
  leaf l (.i(a), .o(l.o));
  assign y = l.o;
endmodule",
    );
    let found: Vec<&str> = flow.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(found, ["W-MULTI-DRIVER", "W-COMB-LOOP"]);
}

#[test]
fn bus_with_a_flip_flop_cell_for_each_bit() {
    let n = 8_000u32;
    let text = format!(
        "module dff (input logic clk, d, output logic q);
           always_ff @(posedge clk) q <= d;
         endmodule
         module top (input logic clk, input logic [{n}:0] d, output logic [{n}:0] y);
           logic [{n}:0] q;
           for (genvar g = 0; g <= {n}; g++) begin : g_bit
             dff ff (.clk, .d(d[g]), .q(q[g]));
             assign y[g] = q[g];
           end
         endmodule
"
    );
    let (design, df) = dataflow_of(&text);
    let q = SignalBits::find(&design, "top.q").unwrap().signal;
    let nets = df.registers.iter().flat_map(|r| df.nets(r));
    let found: std::collections::BTreeSet<(verilox_elab::SignalId, u32, u32)> =
        nets.map(|b| (b.signal, b.lsb, b.width)).collect();
    assert!(found.into_iter().eq((0..=n).map(|bit| (q, bit, 1))));
    assert_eq!(df.registers.len() as u32, n + 1);
}

#[test]
fn nested_wrappers_of_a_flip_flop_need_no_large_caller_stack() {
    let nested = |inner: &str| format!("{}{inner}{}", "{".repeat(200), "}".repeat(200));
    let mut text = String::from(
        "module w0 (input logic clk, input logic [1:0] d, output logic [1:0] q);
           always_ff @(posedge clk) q <= d;
         endmodule
",
    );
    for level in 1..=40 {
        text.push_str(&format!(
            "module w{level} (input logic clk, input logic [1:0] d, output logic [1:0] q);
               logic [1:0] a, b;
               assign a = {};
               assign b = {};
               w{} u (.clk, .d({}), .q);
             endmodule
",
            nested("d"),
            nested("a"),
            level - 1,
            nested("b"),
        ));
    }
    let worker = std::thread::Builder::new().stack_size(STACK);
    let built = worker.spawn(move || dataflow_of(&text)).unwrap().join();
    let (design, df) = built.unwrap();
    let on_small_stack = || {
        let machines = verilox_analysis::state_machines(&design, &df);
        assert!(machines.is_empty());
        df.nets(&df.registers[0])
    };
    let nets = std::thread::scope(|scope| {
        let worker = std::thread::Builder::new().stack_size(SMALL_STACK);
        worker.spawn_scoped(scope, on_small_stack).unwrap().join()
    });
    assert_eq!(nets.unwrap(), [SignalBits::find(&design, "w40.q").unwrap()]);
}

fn loops(s: &verilox_elab::ir::Stmt) -> usize {
    use verilox_elab::ir::Stmt;
    match s {
        Stmt::Loop { body, .. } => 1 + loops(body),
        Stmt::Block(v) => v.iter().map(loops).sum(),
        Stmt::If {
            then_branch: then,
            else_branch: els,
            ..
        } => loops(then) + els.as_deref().map_or(0, loops),
        Stmt::Case { items, default, .. } => {
            items.iter().map(|i| loops(&i.body)).sum::<usize>()
                + default.as_deref().map_or(0, loops)
        }
        _ => 0,
    }
}

#[test]
fn large_nested_procedural_loops_unroll() {
    let text = "module top (input logic [4095:0] a, output logic [4095:0] y);
  always_comb
    for (int i = 0; i < 64; i++)
      for (int j = 0; j < 64; j++)
        y[i*64 + j] = a[j*64 + i];
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let top = &design[design.tops[0]];
    assert_eq!(loops(&top.processes[0].body), 0);
}

#[test]
fn runaway_nested_procedural_loops_share_one_budget() {
    let text = "module top (input logic [7:0] a, output logic [7:0] y);
  always_comb begin
    y = '0;
    for (int i = 0; i >= 0; i++)
      for (int j = 0; j >= 0; j++)
        for (int k = 0; k >= 0; k++)
          y = y ^ a;
  end
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let top = design.tops[0];
    assert_eq!(loops(&design[top].processes[0].body), 3);
    let index = |name: &str| {
        design[top]
            .signals
            .iter()
            .position(|s| s.name == name)
            .unwrap()
    };
    let sig = |name: &str| verilox_elab::SignalId::new(top, index(name));
    let df = verilox_analysis::analyze(&design);
    let sources = df.fan_in(sig("y")).signals;
    assert_eq!(sources.into_iter().collect::<Vec<_>>(), [sig("a")]);
}

#[test]
fn stuck_procedural_loops_stop_at_once() {
    let text = "module top (input logic [999:0] a, output logic [999:0] y);
  for (genvar g = 0; g < 1000; g++) begin : b
    always_comb begin
      y[g] = a[g];
      for (int i = 0; i < 4; i = i < 3) y[g] = ~y[g];
    end
  end
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let top = &design[design.tops[0]];
    assert_eq!(top.processes.len(), 1000);
    assert!(top.processes.iter().all(|p| loops(&p.body) == 1));
}

#[test]
fn endless_loops_leave_the_budget_to_others() {
    for clock in ["forever", "while (1)", "for (;;)", "repeat (100000)"] {
        let text = format!(
            "module top (input logic [3:0] a, output logic [3:0] y);
  logic clk;
  logic [15:0] ticks;
  initial begin
    clk = 0;
    ticks = 0;
    {clock} begin
      #5 clk = !clk;
      ticks = ticks + 1;
    end
  end
  always_comb for (int i = 0; i < 4; i++) y[i] = a[3 - i];
endmodule
"
        );
        let design = elaborate_text(text, verilox_elab::Options::default());
        let top = &design[design.tops[0]];
        let rolled: Vec<usize> = top.processes.iter().map(|p| loops(&p.body)).collect();
        assert_eq!(rolled, [1, 0], "{clock}: {:?}", design.diagnostics);
    }
}

#[test]
fn loops_with_too_many_rounds_leave_the_budget_to_others() {
    for clock in [
        "for (int i = 0; i < 1000000; i++)",
        "for (int i = 1000000; i > 0; i = i - 1)",
        "for (int i = 0; 300000 >= i; i += 3) for (int j = i; j < 400000; j++)",
        "while (n < 900000)",
        "foreach (big[i, j])",
    ] {
        let clocks: String = (0..8)
            .map(|k| {
                format!(
                    "  initial begin
    int n;
    c[{k}] = 0;
    n = 0;
    {clock} begin
      #5 c[{k}] = !c[{k}];
      n = n + 2;
    end
  end
"
                )
            })
            .collect();
        let text = format!(
            "module top (output logic [7:0] c, output logic [3:0] q);
  logic big [0:999][0:999];
{clocks}  initial for (int i = 0; i < 4; i++) #1 q[i] = i[0];
endmodule
"
        );
        let design = elaborate_text(text, verilox_elab::Options::default());
        let top = &design[design.tops[0]];
        let rolled = top.processes.iter().filter(|p| loops(&p.body) > 0).count();
        assert_eq!(rolled, 8, "{clock}: {:?}", design.diagnostics);
    }
}

#[test]
fn loops_that_print_have_no_rounds_to_fill_a_memory() {
    let text = "module top;
  logic [7:0] m [0:4999], n [0:4999];
  initial for (int i = 0; i < 5000; i++) m[i] = 8'(i);
  initial for (int i = 0; i < 5000; i++) begin
    n[i] = 0;
    if (m[i] !== 8'(i)) $display(i);
  end
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    let top = &design[design.tops[0]];
    let rolled: Vec<usize> = top.processes.iter().map(|p| loops(&p.body)).collect();
    assert_eq!(rolled, [0, 1], "{:?}", design.diagnostics);
}

#[test]
fn loop_that_clears_a_memory_leaves_the_budget_to_logic() {
    let text = "module top (input logic clk, input logic [3:0] we, input logic [14:0] a,
            input logic [31:0] d, output logic [31:0] q);
  logic [31:0] mem [0:32767];
  initial for (int i = 0; i < 32768; i++) mem[i] = 32'h0;
  always_ff @(posedge clk) begin
    for (int b = 0; b < 4; b++) if (we[b]) mem[a][b*8 +: 8] <= d[b*8 +: 8];
    q <= mem[a];
  end
endmodule
";
    let (design, df) = dataflow_of(text);
    assert!(df.diagnostics.is_empty(), "{:?}", df.diagnostics);
    let top = &design[design.tops[0]];
    assert!(top.processes.iter().all(|p| loops(&p.body) == 0));
}

#[test]
fn loops_run_as_often_as_their_condition_lets_them() {
    for (head, body, rounds) in [
        ("for (int i = 0; i < 4096; i++)", "", Some(4096)),
        ("for (int i = 0; i <= 4096; i++)", "", None),
        ("for (int i = 100000; i > 0; i = i - 50)", "", Some(2000)),
        (
            "for (int i = 0; i < 100000; i++)",
            "if (n == 9) break;",
            Some(9),
        ),
        (
            "for (int i = 0; i < 100000; i++)",
            "if (n > 9) i = 99999;",
            Some(10),
        ),
        (
            "for (int i = 0; i < 100000; i++)",
            "for (i = i; n % 50 != 0; i++) n++;",
            None,
        ),
        ("for (int i = -5; i < 32'd100000; i++)", "", Some(0)),
        ("for (int i = -5; i > 32'd3; i++)", "", Some(5)),
        ("for (logic [12:0] i = 8000; i > 100; i++)", "", Some(192)),
        ("for (logic signed [7:0] i = 0; i >= 0; i++)", "", Some(128)),
        ("while (n < last)", "last = last - 50;", Some(1961)),
    ] {
        let text = format!(
            "module top (output int y);
  always_comb begin
    int n, last;
    n = 0;
    last = 100000;
    {head} begin
      n = n + 1;
      {body}
    end
    y = n;
  end
endmodule
"
        );
        let (design, df) = dataflow_of(&text);
        let out = verilox_analysis::to_text(&design, &df, &|_| String::new());
        let out = out.replace("32'd", "");
        let value = rounds.map_or("unknown()".to_string(), |n: u32| n.to_string());
        assert!(
            out.contains(&format!("<- {value}\n")),
            "{head} {body}\n{out}"
        );
    }
}

#[test]
fn generate_copies_share_the_instance_unroll_budget() {
    let text = "module top (input logic [15:0] a, output logic [63:0] y);
  for (genvar g = 0; g < 64; g++) begin : b
    always_comb begin
      y[g] = 1'b0;
      for (int i = 0; i < 64; i++)
        for (int j = 0; j < 16; j++)
          y[g] = y[g] ^ a[j];
    end
  end
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let top = &design[design.tops[0]];
    assert_eq!(top.processes.len(), 64);
    let rolled: Vec<usize> = top.processes.iter().map(|p| loops(&p.body)).collect();
    assert_eq!(rolled[0], 0);
    assert!(rolled[63] > 0, "{rolled:?}");
}

#[test]
fn runaway_constant_function_runs_once_per_scope_and_arguments() {
    let text = "module leaf (output logic [7:0] y);
  function automatic int spin(input int n);
    while (n > 0) n++;
    return n;
  endfunction
  localparam int P = spin(1);
  assign y = 8'(P);
endmodule

module top (output logic [63:0] y);
  function automatic int spin(input int n);
    while (n > 0) n++;
    return n;
  endfunction
  for (genvar g = 0; g < 64; g++) begin : b
    localparam int Q = spin(1);
    assign y[g] = Q[0];
  end
  leaf u [0:63] ();
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert_eq!(codes(&design), ["E-ELAB-LIMIT", "E-ELAB-LIMIT"]);
    assert_eq!(design.instances().len(), 65);
}

#[test]
fn extreme_constant_selects_give_x() {
    let text = "module top (output logic [7:0] y);
  localparam logic [0:7] Q = 8'h5A;
  localparam logic [7:0] A = Q[64'sh8000_0000_0000_0000];
  localparam logic [7:0] B = Q[64'sh7FFF_FFFF_FFFF_FFFF +: 2];
  localparam logic [7:0] C = Q[64'sh8000_0000_0000_0000 -: 2];
  localparam logic [7:0] D = Q[0:64'sh7FFF_FFFF_FFFF_FFFF];
  localparam logic [7:0] E = Q[0:32'hFFFF_FFFF];
  assign y = A ^ B ^ C ^ D ^ E;
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    let dump = verilox_elab::to_text(&design);
    for p in ["A", "B", "C", "D", "E"] {
        assert!(
            dump.lines()
                .any(|l| l.starts_with(&format!("  localparam {p} = 8'")) && l.ends_with('x')),
            "{dump}"
        );
    }
}

#[test]
fn constant_function_writes_only_the_bits_inside() {
    let text = "module top;
  function automatic logic [7:0] fill(input logic [3:0] x);
    fill = 8'h5a;
    for (int i = 0; i < 8; i += 3) fill[i -: 3] = x ^ i;
    fill[9:7] = 3'b001;
  endfunction
  localparam logic [7:0] P = fill(5);
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    let value = &design[design.tops[0]].params[0].value;
    assert_eq!(value.display(), "8'd189");
}

#[test]
fn endless_constant_recursion_is_one_error() {
    let text = "module top;
  function automatic int endless(input int n);
    return endless(n + 1) + 1;
  endfunction
  localparam int P = endless(1);
endmodule
";
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| {
            let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
            assert_eq!(codes(&design), ["E-ELAB-LIMIT"]);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn calls_that_multiply_share_the_unroll_budget() {
    let mut text = String::from(
        "module top (input logic [7:0] a, output logic [7:0] y);
  task automatic t0(inout logic [7:0] v); v = v + a; endtask
",
    );
    for i in 1..40 {
        let call = format!("t{}(v);", i - 1);
        text.push_str(&format!(
            "  task automatic t{i}(inout logic [7:0] v); {call} {call} endtask\n"
        ));
    }
    text.push_str("  always_comb begin y = 0; t39(y); end\nendmodule\n");
    let design = elaborate_text(text, verilox_elab::Options::default());
    let df = verilox_analysis::analyze(&design);
    let unfollowed = df
        .diagnostics
        .iter()
        .any(|d| d.code.as_str() == "W-UNFOLLOWED");
    assert!(unfollowed, "{:?}", df.diagnostics);
}

#[test]
fn crossing_of_a_value_behind_64_conditions() {
    let text = "module top (input logic ca, cb, input logic [63:0] a, b, output logic [1:0] q);
  logic [1:0] s, m;
  always_ff @(posedge ca) begin
    s <= 0;
    for (int i = 0; i < 64; i++) if (a[i]) begin if (b[i]) s <= 2'(i); end
  end
  always_ff @(posedge cb) begin m <= s; q <= m; end
endmodule
";
    let (design, df) = dataflow_of(text);
    let crossings = df.clock_crossings(&design, &[]);
    assert_eq!(crossings.len(), 1);
    assert_eq!(crossings[0].protection.as_str(), "skewed");
}

#[test]
fn arbiter_with_jumps_in_64_calls() {
    let text =
        "module top (input logic [63:0] r, input logic [63:0][3:0] p, output logic [63:0][3:0] y);
  function automatic logic [3:0] pick(input logic [63:0] r, input logic [63:0][3:0] p, input int s);
    logic [3:0] best;
    best = 0;
    for (int i = 0; i < 64; i++) begin
      automatic int k = (i + s) % 64;
      if (!r[k]) continue;
      if (p[k] > best) best = p[k];
      if (best == 4'hf) return 4'(k);
    end
    return best;
  endfunction
  always_comb for (int i = 0; i < 64; i++) y[i] = pick(r, p, i);
endmodule
";
    let (design, df) = dataflow_of(text);
    let bits = SignalBits::find(&design, "top.y").unwrap();
    assert!(df.drivers_of(bits.signal).next().is_some());
}

#[test]
fn functions_that_multiply_share_a_budget() {
    let mut text = String::from(
        "module top (input logic [7:0] a, output logic [7:0] y, z);
  function automatic logic [7:0] f0(input logic [7:0] x); return x + a; endfunction
",
    );
    for i in 1..32 {
        let call = |x: &str| format!("f{}({x})", i - 1);
        text.push_str(&format!(
            "  function automatic logic [7:0] f{i}(input logic [7:0] x); return {} ^ {}; endfunction\n",
            call("x"),
            call("x + 1")
        ));
    }
    text.push_str("  assign y = f31(a);\n  assign z = f3(a);\nendmodule\n");
    let (design, df) = dataflow_of(&text);
    let value = |name: &str| {
        let bits = SignalBits::find(&design, name).unwrap();
        df.drivers_of(bits.signal).next().unwrap().value.clone()
    };
    let calls = |name: &str| {
        let is_call = |n: &Node| matches!(n, Node::Op { op, .. } if op.starts_with('f'));
        let (mut open, mut seen) = (vec![value(name)], HashSet::new());
        while let Some(n) = open.pop() {
            if is_call(&n) {
                return true;
            }
            if let Node::Op { args, .. } = &*n {
                open.extend(
                    args.iter()
                        .filter(|a| seen.insert(NodeRef::clone(a)))
                        .cloned(),
                );
            }
        }
        false
    };
    assert!(calls("top.y"));
    assert!(!calls("top.z"));
}

#[test]
fn value_of_a_loop_that_breaks_grows_with_its_length() {
    let length = |n: usize| {
        let text = format!(
            "module top (input logic [{}:0] v, output logic [15:0] y);
               always_comb begin
                 y = 16'hffff;
                 for (int i = 0; i < {n}; i++) if (v[i]) begin y = 16'(i); break; end
               end
             endmodule",
            n - 1
        );
        let (design, df) = dataflow_of(&text);
        verilox_analysis::to_text(&design, &df, &|_| String::new()).len()
    };
    let (short, long) = (length(64), length(512));
    assert!(long < 10 * short, "{short} {long}");
}

#[test]
fn function_with_4000_returns_keeps_its_value() {
    let returns: String = (0..4000)
        .map(|i| format!("    if (v == {i}) return 13'd{};\n", i + 1))
        .collect();
    let text = format!(
        "module top (input logic [11:0] a, input logic [3999:0] v, output logic [12:0] y, z);
  function automatic logic [12:0] listed(input logic [11:0] v);
{returns}    return 0;
  endfunction
  function automatic logic [12:0] first(input logic [3999:0] v);
    for (int i = 0; i < 4000; i++) if (v[i]) return 13'(i);
    return '1;
  endfunction
  assign y = listed(a);
  assign z = first(v);
endmodule
"
    );
    let (design, df) = dataflow_of(&text);
    for (output, input) in [("top.y", "top.a"), ("top.z", "top.v")] {
        let [output, input] = [output, input].map(|n| SignalBits::find(&design, n).unwrap());
        let driver = df.drivers_of(output.signal).next().unwrap();
        assert!(matches!(&*driver.value, Node::Mux { .. }), "{output:?}");
        assert_eq!(df.fan_in_bits(output, &Default::default()).bits, [input]);
    }
}

#[test]
fn many_memories_keep_their_own_reads() {
    let text = "module top (input logic clk, input logic [7:0] a, input logic [1:0] s);
  for (genvar g = 0; g < 1000; g++) begin : b
    logic [7:0] mem [4];
    logic [7:0] r;
    always_ff @(posedge clk) mem[s] <= a;
    assign r = mem[s];
  end
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let df = verilox_analysis::analyze(&design);
    let name = |s: verilox_elab::SignalId| design[s.instance()].signals[s.index()].name.clone();
    assert_eq!(df.memories.len(), 1000);
    for m in &df.memories {
        let reads: Vec<String> = m.reads.iter().map(|r| name(r.target)).collect();
        assert_eq!(reads, [name(m.signal).replace(".mem", ".r")]);
    }
}

fn run_case_decoder(n: usize) {
    let arms: String = (0..n)
        .map(|i| format!("      {i}: y = (a + {i}) ^ (b - {i}) ^ (a & b);\n"))
        .collect();
    let text = format!(
        "module top (input logic [15:0] s, a, b, output logic [15:0] y);
  always_comb begin
    y = '0;
    case (s)
{arms}    endcase
  end
endmodule
"
    );
    let design = elaborate_text(text, verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let top = design.tops[0];
    let names: Vec<&str> = design[top]
        .signals
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(names, ["s", "a", "b", "y"]);
    let sig = |index| verilox_elab::SignalId::new(top, index);
    let df = verilox_analysis::analyze(&design);
    assert_eq!(df.drivers_of(sig(3)).count(), 1);
    let sources = df.fan_in(sig(3)).signals;
    assert_eq!(
        sources.into_iter().collect::<Vec<_>>(),
        [sig(0), sig(1), sig(2)]
    );
}

#[test]
fn long_case_over_one_variable_moves_its_values() {
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| run_case_decoder(2_000));
    assert!(worker.is_ok_and(|h| h.join().is_ok()));
}

fn run_case_keeping_a_large_value(n: usize) {
    let arms: String = (1..n).map(|i| format!("      {i}: ;\n")).collect();
    let text = format!(
        "module top (input logic [15:0] s, a, output logic [15:0] y);
  always_comb begin
    y = a;
    for (int i = 0; i < 14; i++) y = y + y;
    case (s)
{arms}      0: y = ~y;
    endcase
  end
endmodule
"
    );
    let design = elaborate_text(text, verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let top = design.tops[0];
    let sig = |index| verilox_elab::SignalId::new(top, index);
    let df = verilox_analysis::analyze(&design);
    let sources = df.fan_in(sig(2)).signals;
    assert_eq!(sources.into_iter().collect::<Vec<_>>(), [sig(0), sig(1)]);
}

#[test]
fn long_case_that_keeps_a_large_value_shares_it() {
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| run_case_keeping_a_large_value(2_000));
    assert!(worker.is_ok_and(|h| h.join().is_ok()));
}

#[test]
fn runaway_generate_loop_stops_with_an_error() {
    let text = "module top;\n  for (genvar i = 0; i < 200000; i++) begin : g\n  end\nendmodule\n";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert_eq!(codes(&design), ["E-ELAB-LIMIT"]);
}

#[test]
fn runaway_generate_loop_runs_once_per_design() {
    let text = "module leaf #(parameter int P = 0);
  for (genvar j = 0; j >= 0; j++) begin : h
    logic [7:0] t;
    assign t = 8'(P);
  end
endmodule

module top;
  for (genvar i = 0; i < 1000; i++) begin : g
    leaf #(i) u ();
  end
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert_eq!(codes(&design), ["E-ELAB-LIMIT"]);
    assert_eq!(design.instances().len(), 1001);
}

#[test]
fn overrides_of_equal_value_share_one_elaboration() {
    let text = "module leaf #(parameter int W = 8, parameter logic [W-1:0] V = 0, parameter U = 1)
  (input logic [W-1:0] a); endmodule
module top (input logic [15:0] a);
  for (genvar i = 0; i < 6; i++) begin : g
    leaf #(.U(i / 6 + 1), .V(i % 2 + 1), .W(i % 2 + 8)) u (a);
  end
endmodule
";
    let design = elaborate_text(text.into(), verilox_elab::Options::default());
    let signals = |k: usize| {
        let id = design.find(&format!("top.g[{k}].u")).unwrap();
        design[id].signals.as_ptr()
    };
    assert_ne!(signals(0), signals(1));
    for k in 2..6 {
        assert_eq!(signals(k), signals(k % 2));
    }
}

#[test]
fn large_enum_range_declares_every_constant() {
    let text = "module top (output logic [15:0] y);
  typedef enum logic [15:0] {S[20000]} big_e;
  big_e s;
  assign s = S19999;
  assign y = s;
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let top = &design[design.tops[0]];
    let s = top.signals.iter().find(|s| s.name == "s").unwrap();
    assert_eq!(s.ty.enum_values.len(), 20_000);
    let df = verilox_analysis::analyze(&design);
    assert!(df.diagnostics.is_empty(), "{:?}", df.diagnostics);
}

fn run_nested_system_calls(n: usize) {
    let text = format!(
        "module top (input logic [3:0] a, output logic [3:0] y);
  for (genvar i = 0; i < 4; i++) begin : g
    assign y[i] = {}a[i]{};
  end
endmodule
",
        "$signed(".repeat(n),
        ")".repeat(n)
    );
    let design = elaborate_text(text, verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    assert_eq!(design[design.tops[0]].processes.len(), 4);
}

#[test]
fn deeply_nested_system_calls() {
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| run_nested_system_calls(300));
    assert!(worker.is_ok_and(|h| h.join().is_ok()));
}

#[test]
fn unnamed_generate_loops_inside_a_long_loop() {
    let text = "module top (input logic a);
  for (genvar i = 0; i < 5000; i++) begin : g
    for (genvar j = 0; j < 1; j++) begin
      logic t;
      assign t = a;
    end
  end
endmodule
";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let signals = &design[design.tops[0]].signals;
    assert!(signals.iter().any(|s| s.name == "g[4999].genblk1[0].t"));
}

#[test]
fn nested_generate_loops_share_the_instance_budget() {
    let text = "module top;
  for (genvar i = 0; i < 4000; i++) begin : g
    for (genvar j = 0; j < 3; j++) begin : h
      logic t;
    end
  end
endmodule
";
    let mut options = verilox_elab::Options::default();
    options.max_instances = Some(5000);
    let design = elaborate_text(text.to_string(), options);
    assert_eq!(codes(&design), ["E-ELAB-LIMIT"]);
    assert!(design[design.tops[0]].signals.len() < 5000);
}

#[test]
fn instance_budget_stops_elaboration_with_one_error() {
    let mut text =
        String::from("module leaf (input logic a);\nendmodule\nmodule top (input logic a);\n");
    for i in 0..50 {
        text.push_str(&format!("  leaf u{i} [99:0] (.a(a));\n"));
    }
    text.push_str("endmodule\n");
    let mut options = verilox_elab::Options::default();
    options.max_instances = Some(1000);
    let design = elaborate_text(text, options);
    assert_eq!(codes(&design), ["E-ELAB-LIMIT"]);
    assert!(design.instances().len() <= 1000);
}

#[test]
fn large_case_state_machine_is_extracted() {
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| run_case_fsm(2_000));
    assert!(worker.is_ok_and(|h| h.join().is_ok()));
}

#[test]
fn large_one_hot_state_machine_is_extracted() {
    let n = 100;
    let arms: String = (0..n)
        .map(|i| format!("state[{i}]: if (go) state <= {n}'d1 << {};\n", (i + 1) % n))
        .collect();
    let (design, df) = dataflow_of(&format!(
        "module top (input logic clk, rst, go, output logic [{n}-1:0] state);
           always_ff @(posedge clk)
             if (rst) state <= 1;
             else case (1'b1) {arms} endcase
         endmodule"
    ));
    let fsms = verilox_analysis::state_machines(&design, &df);
    assert_eq!(fsms.len(), 1);
    assert_eq!(fsms[0].states.len(), n);
    assert_eq!(fsms[0].transitions.len(), n + n - 1);
}

#[test]
fn register_that_loads_a_large_table_is_no_state_machine() {
    let arms: String = (0..8000)
        .map(|i| format!("{i}: q <= {};\n", i * 40503 % 65536))
        .collect();
    let (design, df) = dataflow_of(&format!(
        "module top (input logic clk, input logic [12:0] a, output logic [15:0] q);
           always_ff @(posedge clk) case (a) {arms} default: q <= 0; endcase
         endmodule"
    ));
    assert!(verilox_analysis::state_machines(&design, &df).is_empty());
}

#[test]
fn findings_in_long_blocks_take_linear_time() {
    let n = 4000;
    let each = |f: &dyn Fn(usize) -> String| (0..n).map(f).collect::<String>();
    let sums = each(&|_| "    sum += a;\n".into());
    let items = each(&|i| format!("      {}: item = 1'b1;\n", i + 16));
    let conditions = each(&|i| format!("if (b[{}]) chain = a[{}];\n    else ", i % 8, i % 4));
    let text = format!(
        "module top (input logic signed [3:0] a, input logic [3:0] s, input logic [7:0] b,
  output logic [7:0] sum, output logic item, chain, output logic [{}:0] bits);
  always_comb begin
    sum = b;
{sums}  end
  always_comb
    case (s)
{items}      default: item = 1'b0;
    endcase
  always_comb
    {conditions}chain = 1'b0;
  initial for (int i = 0; i < {n}; i++) bits[2 * i] = 1'b0;
  for (genvar i = 0; i < {n}; i++) begin : g
    always_comb bits[2 * i + 1] = b[0];
  end
endmodule
",
        2 * n - 1
    );
    let design = elaborate_text(text, verilox_elab::Options::default());
    let df = verilox_analysis::analyze(&design);
    let count = |code: &str| codes(&design).iter().filter(|c| **c == code).count();
    assert_eq!(count("W-SIGN-LOST"), n);
    assert_eq!(count("W-CASE-NEVER"), n);
    assert_eq!(count("W-COND-COVERED"), 1);
    let several = |d: &verilox_diag::Diagnostic| d.code.as_str() == "W-MULTI-DRIVER";
    assert!(!df.diagnostics.iter().any(several));
}

#[test]
fn constant_passes_a_long_chain_through_one_vector() {
    let n = 30_000u32;
    let text = format!(
        "module top (input logic a, output logic [{n}:0] t);
           assign t[0] = a;
           for (genvar i = 0; i < {n}; i++) begin : g
             assign t[i + 1] = ~t[i];
           end
         endmodule
"
    );
    let (design, df) = dataflow_of(&text);
    let bits = |name| SignalBits::find(&design, name).unwrap();
    let one = verilox_const::LogicVec::from_u64(1, 1, false);
    let fixed = df.with_constants(&[(bits("top.a"), one)]);
    let last = fixed.drivers_of_bits(SignalBits::new(bits("top.t").signal, n, 1));
    let values: Vec<_> = last.map(|d| d.value.clone()).collect();
    assert!(
        matches!(&*values[0], verilox_analysis::Node::Const(v) if v.to_u64() == Some(1)),
        "{values:?}"
    );
}

#[test]
fn long_operator_chain_passes_every_stage() {
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| run_chain(20_000));
    assert!(worker.is_ok_and(|h| h.join().is_ok()));
}

#[test]
fn bit_queries_follow_a_long_ripple_through_one_vector() {
    let n = 8000u32;
    let text = format!(
        "module top (input logic [{n}:0] x, output logic [{n}:0] c);
           assign c[0] = x[0];
           for (genvar i = 0; i < {n}; i++) begin : g
             assign c[i + 1] = c[i] ^ x[i + 1];
           end
         endmodule
"
    );
    let design = elaborate_text(text, verilox_elab::Options::default());
    let df = verilox_analysis::analyze(&design);
    let bit = |signal, lsb| {
        let id = verilox_elab::SignalId::new(design.tops[0], signal);
        SignalBits::new(id, lsb, 1)
    };
    let stop = Default::default();
    let reached = df.fan_out_bits(&design, bit(0, 0), &stop);
    assert_eq!(reached.iter().map(|b| b.width).sum::<u32>(), n + 1);
    let cone = df.fan_in_bits(bit(1, n), &stop);
    assert_eq!(cone.bits.iter().map(|b| b.width).sum::<u32>(), n + 1);
    let path = df.path(bit(0, 0), bit(1, n), false).unwrap();
    assert_eq!(path.len(), n as usize + 1);
}

/// A caller's stack of a test thread, smaller than what deep recursion in
/// elaboration and RTLIL emission takes in a debug build.
const SMALL_STACK: usize = 2 << 20;

#[test]
fn recursion_64_deep_needs_no_large_caller_stack() {
    let text = "module top (input logic [62:0] a, output logic [7:0] y, output int d);
  function automatic int depth(input int n);
    return n == 0 ? 0 : 1 + depth(n - 1);
  endfunction
  function automatic logic [7:0] ones(input logic [62:0] v);
    if (v == 0) return 0;
    return {7'b0, v[0]} + ones(v >> 1);
  endfunction
  localparam int D = depth(62);
  assign y = ones(a);
  assign d = D;
endmodule
";
    let dir = std::env::temp_dir().join(format!("verilox-deep-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("deep.sv");
    std::fs::write(&path, text).unwrap();
    let mut sources = verilox::Sources::default();
    sources.files.push(path);
    let worker = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || {
            let c = verilox::compile(&sources).unwrap();
            let rtlil = verilox::codegen::emit_rtlil(&c.design);
            (c.diagnostics, rtlil.diagnostics, rtlil.text)
        });
    let result = worker.unwrap().join();
    let _ = std::fs::remove_dir_all(&dir);
    let (compile_diags, rtlil_diags, text) = result.unwrap();
    assert!(compile_diags.is_empty(), "{compile_diags:?}");
    assert!(rtlil_diags.is_empty(), "{rtlil_diags:?}");
    assert!(text.contains("module \\top"));
}

#[test]
fn functions_that_multiply_share_a_budget_in_rtlil() {
    let chain = |n: usize| {
        let mut text = String::from(
            "module top (input logic [7:0] a, output logic [7:0] y);
  function automatic logic [7:0] f0(input logic [7:0] x); return x + 1; endfunction
",
        );
        for i in 1..n {
            let f = i - 1;
            text.push_str(&format!(
                "  function automatic logic [7:0] f{i}(input logic [7:0] x); return f{f}(x) ^ f{f}(~x); endfunction\n"
            ));
        }
        text.push_str(&format!("  assign y = f{}(a);\nendmodule\n", n - 1));
        verilox_codegen::emit_rtlil(&elaborate_text(text, Default::default())).diagnostics
    };
    assert!(chain(12).is_empty());
    let found = chain(40);
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn lets_that_multiply_are_one_error() {
    let mut text = String::from("module top (input logic a, output logic y);\n  let f0(x) = ~x;\n");
    for i in 1..40 {
        let f = i - 1;
        text.push_str(&format!("  let f{i}(x) = f{f}(x) ^ f{f}(~x);\n"));
    }
    text.push_str("  assign y = f39(a);\nendmodule\n");
    let design = elaborate_text(text, Default::default());
    assert_eq!(codes(&design), ["E-ELAB-LIMIT"]);
}

/// How much longer the text gets when `n` doubles.
fn growth(text: impl Fn(usize) -> String, n: usize) -> f64 {
    text(2 * n).len() as f64 / text(n).len() as f64
}

#[test]
fn register_for_each_arm_of_a_case_is_enabled_by_its_arm() {
    let text = |n: usize| {
        let names: Vec<String> = (0..n).map(|i| format!("r{i}")).collect();
        let arms: String = (0..n).map(|i| format!("{i}: r{i} <= d;\n")).collect();
        let (design, df) = dataflow_of(&format!(
            "module top (input logic clk, input logic [15:0] a, input logic [7:0] d,
  output logic [7:0] {});
  always_ff @(posedge clk) case (a) {arms} endcase
endmodule",
            names.join(", ")
        ));
        verilox_analysis::to_text(&design, &df, &|_| String::new())
    };
    assert!(growth(text, 200) < 2.5);
}

#[test]
fn long_else_if_chain_passes_every_stage() {
    let n = 10_000;
    let chain: String = (0..n)
        .map(|i| format!("if (a == {i}) y = {i}; else "))
        .collect();
    let (design, df) = dataflow_of(&format!(
        "module top (input logic [15:0] a, output logic [15:0] y);
  always_comb {chain} y = 1;
endmodule"
    ));
    assert!(design.diagnostics.is_empty() && df.diagnostics.is_empty());
    let rtlil = verilox_codegen::emit_rtlil(&design);
    assert_eq!(rtlil.text.matches("switch ").count(), n);
}

#[test]
fn rtlil_of_a_long_else_if_chain_grows_with_its_length() {
    let text = |n: usize| {
        let chain: String = (0..n)
            .map(|i| format!("if (a == {i}) y = {i}; else "))
            .collect();
        let text = format!(
            "module top (input logic [15:0] a, output logic [15:0] y);
  always_comb {chain} y = 1;
endmodule"
        );
        verilox_codegen::emit_rtlil(&elaborate_text(text, Default::default())).text
    };
    assert!(growth(text, 300) < 2.5);
}

#[test]
fn names_in_a_long_generate_loop_and_a_large_structure_are_found_at_once() {
    let n = 5000;
    let members: String = (0..n).map(|i| format!("logic f{i};")).collect();
    let values: Vec<String> = (0..n).map(|i| format!("f{i}: a[{i}]")).collect();
    let text = format!(
        "module top (input logic [{0}:0] a, output logic [{0}:0] q, x);
  for (genvar i = 0; i < {n}; i++) begin : g
    logic t;
    assign t = ~a[i];
  end
  for (genvar i = 0; i < {n}; i++) assign q[i] = g[i].t;
  struct packed {{ {members} }} s;
  assign s = '{{ {1} }}, x = s;
endmodule",
        n - 1,
        values.join(", ")
    );
    let design = elaborate_text(text, Default::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
}

#[test]
fn steps_of_steps_are_errors_and_do_not_double() {
    let steps = "++ ".repeat(200);
    let text = format!(
        "module top (input logic [3:0] a, output logic [3:0] y);
  task automatic t(input logic [3:0] x); y = x; endtask
  always_comb t({steps} y);
endmodule"
    );
    let design = elaborate_text(text, Default::default());
    assert!(codes(&design).contains(&"E-NOT-TARGET"));
}
