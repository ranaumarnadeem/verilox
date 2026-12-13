// SPDX-License-Identifier: Apache-2.0
//! Long inputs stay within time and stack: a flat chain of operators builds
//! a tree as deep as the chain is long.

use verilox_hir::{Input, Library};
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
    let lib = Library::build(&[Input {
        file,
        pp: &pp,
        parse: &tree,
        library: false,
    }]);
    let design = verilox_elab::elaborate(
        &lib,
        &verilox_elab::Options {
            tops: vec!["top".into()],
            blackbox_unknown: false,
            max_instances: None,
        },
    );
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    let df = verilox_analysis::analyze(&design);
    assert_eq!(
        df.drivers_of(verilox_elab::SignalId {
            inst: design.tops[0],
            index: 1,
        })
        .count(),
        1
    );
    assert!(!verilox_codegen::emit(&tree.syntax()).is_empty());
    assert!(!verilox_codegen::emit_elaborated(&design, &lib).is_empty());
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
    let lib = Library::build(&[Input {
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
    let lib = Library::build(&[Input {
        file,
        pp: &pp,
        parse: &tree,
        library: false,
    }]);
    let design = verilox_elab::elaborate(&lib, &verilox_elab::Options::default());
    assert!(design.diagnostics.is_empty(), "{:?}", design.diagnostics);
    assert_eq!(design.instances[design.tops[0]].signals.len(), n + 2);
}

fn elaborate_text(text: String, options: verilox_elab::Options) -> verilox_elab::Design {
    let mut db = SourceDb::new();
    let file = db.add("limit.sv".to_string(), text);
    let pp = preprocess(&mut db, file, &Options::default());
    let tree = parse(&db, &pp, &ParseOptions::default());
    let lib = Library::build(&[Input {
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
fn crc_loop_stays_bounded_and_keeps_dependencies() {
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
    let sig = |name: &str| verilox_elab::SignalId {
        inst: top,
        index: design.instances[top]
            .signals
            .iter()
            .position(|s| s.name == name)
            .unwrap(),
    };
    let df = verilox_analysis::analyze(&design);
    let (sources, _) = df.fan_in(sig("y"));
    assert_eq!(sources.into_iter().collect::<Vec<_>>(), [sig("d")]);
    assert!(df.diagnostics.is_empty(), "{:?}", df.diagnostics);
}

#[test]
fn runaway_generate_loop_stops_with_an_error() {
    let text = "module top;\n  for (genvar i = 0; i < 200000; i++) begin : g\n  end\nendmodule\n";
    let design = elaborate_text(text.to_string(), verilox_elab::Options::default());
    assert_eq!(codes(&design), ["E-ELAB-LIMIT"]);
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
    let signals = &design.instances[design.tops[0]].signals;
    assert!(signals.iter().any(|s| s.name == "g[4999].genblk1[0].t"));
}

#[test]
fn nested_generate_loops_share_the_instance_budget() {
    let text = "module top;
  for (genvar i = 0; i | 2; i++) begin : g
    for (genvar j = 0; j < 3; j++) begin : h
      logic t;
    end
  end
endmodule
";
    let options = verilox_elab::Options {
        max_instances: Some(5000),
        ..verilox_elab::Options::default()
    };
    let design = elaborate_text(text.to_string(), options);
    assert_eq!(codes(&design), ["E-ELAB-LIMIT"]);
    assert!(design.instances[design.tops[0]].signals.len() < 5000);
}

#[test]
fn instance_budget_stops_elaboration_with_one_error() {
    let mut text =
        String::from("module leaf (input logic a);\nendmodule\nmodule top (input logic a);\n");
    for i in 0..50 {
        text.push_str(&format!("  leaf u{i} [99:0] (.a(a));\n"));
    }
    text.push_str("endmodule\n");
    let options = verilox_elab::Options {
        max_instances: Some(1000),
        ..verilox_elab::Options::default()
    };
    let design = elaborate_text(text, options);
    assert_eq!(codes(&design), ["E-ELAB-LIMIT"]);
    assert!(design.instances.len() <= 1000);
}

#[test]
fn large_case_state_machine_is_extracted() {
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| run_case_fsm(2_000));
    assert!(worker.is_ok_and(|h| h.join().is_ok()));
}

#[test]
fn long_operator_chain_passes_every_stage() {
    let worker = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| run_chain(20_000));
    assert!(worker.is_ok_and(|h| h.join().is_ok()));
}
