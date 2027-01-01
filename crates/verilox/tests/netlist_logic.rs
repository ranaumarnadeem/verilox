// SPDX-License-Identifier: Apache-2.0
//! Netlists of modules that do more than connect instances: what is kept as
//! logic, and how edits go around it.

use verilox::elab::Direction;
use verilox::netlist::{Cell, EditError, Module, ModuleId, NetBit, Netlist, Terminal, Terminals};
use verilox::{compile, Sources};

#[allow(clippy::unwrap_used)] // only tests call it
fn read(text: &str) -> Netlist {
    let mut sources = Sources::default();
    sources.texts.push(("top.sv".to_string(), text.to_string()));
    sources.blackbox_unknown = true;
    let compiled = compile(&sources).unwrap();
    assert!(!compiled.has_errors(), "{:?}\n{text}", compiled.diagnostics);
    compiled.netlist().unwrap()
}

#[allow(clippy::unwrap_used)] // only tests call it
fn top(n: &Netlist) -> ModuleId {
    n.module("top").unwrap()
}

fn logic(m: &Module) -> Vec<String> {
    m.logic().collect()
}

fn names(m: &Module) -> Vec<&str> {
    m.instances().map(|(_, i)| &*i.name).collect()
}

/// The terminals of a net of one bit, as text.
#[allow(clippy::unwrap_used)] // only tests call it
fn ends(m: &Module, net: &str) -> [Vec<String>; 3] {
    let Terminals {
        drivers,
        loads,
        unknown,
        ..
    } = m.terminals(m.net(net).unwrap(), 0);
    [drivers, loads, unknown].map(|list| list.iter().map(|t| m.describe(t)).collect())
}

/// Reads the Verilog of a netlist again.
fn check(n: &Netlist) -> String {
    let text = n.verilog();
    read(&text);
    text
}

const PIPE: &str = "module top(input clk, input rst_n, input a, input b, output reg q, output z);
  wire n, m;
  INV u1 (.A(a), .Y(n));
  assign m = n & b;
  always @(posedge clk or negedge rst_n)
    if (!rst_n) q <= 1'b0;
    else q <= m;
  assign z = m;
  BUF u2 (.A(~q), .Y());
endmodule
";

#[test]
fn instances_and_nets_beside_logic_are_a_structure() {
    let n = read(PIPE);
    let m = &n[top(&n)];
    assert!(!m.is_text());
    assert_eq!(names(m), ["u1", "u2"]);
    assert_eq!(m.assigns().len(), 1);
    let expected = [
        "assign m = n & b;",
        "always @(posedge clk or negedge rst_n) if (!rst_n) q <= 1'b0;\nelse q <= m;",
        "assign u2_A = ~q;",
    ];
    assert_eq!(logic(m), expected);
    let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(ends(m, "n"), [vec![], list(&["logic 0"]), list(&["u1.Y"])]);
    assert_eq!(ends(m, "m")[0], ["logic 0"]);
    assert_eq!(ends(m, "m")[1], ["assign 0", "logic 1"]);
    assert_eq!(ends(m, "q")[0], ["logic 1"]);
    assert_eq!(ends(m, "q")[1], ["q", "logic 2"]);
    assert_eq!(ends(m, "rst_n")[1], ["logic 1"]);
    check(&n);
}

#[test]
fn logic_follows_a_renamed_net() {
    let mut n = read(PIPE);
    let t = top(&n);
    let m = n[t].net("m").unwrap();
    n.rename_net(t, m, "m.new").unwrap();
    n.rename_port(t, "q", "out").unwrap();
    let found = logic(&n[t]);
    assert_eq!(found[0], "assign \\m.new = n & b;");
    assert_eq!(found[2], "assign u2_A = ~out;");
    assert!(check(&n).contains("else out <= \\m.new ;"));
}

#[test]
fn a_net_in_logic_stays_and_a_name_in_logic_is_taken() {
    let mut n = read(
        "module top(input [3:0] a, output reg [3:0] y);
  localparam W = 4;
  wire unused;
  always @* begin : swap
    integer k;
    for (k = 0; k < W; k = k + 1) y[k] = a[W - 1 - k];
  end
endmodule
",
    );
    let t = top(&n);
    n.remove_port(t, "a").unwrap();
    let a = n[t].net("a").unwrap();
    assert_eq!(n.remove_net(t, a), Err(EditError::InUse("a".into())));
    for name in ["W", "swap", "k"] {
        assert_eq!(n.add_net(t, name, 1), Err(EditError::Taken(name.into())));
    }
    let unused = n[t].net("unused").unwrap();
    n.remove_net(t, unused).unwrap();
    check(&n);
}

#[test]
fn a_buffer_goes_between_logic_and_its_loads() {
    let mut n = read(PIPE);
    let t = top(&n);
    let before = n.verilog();
    let q = n[t].net("q").unwrap();
    let on = n[t].terminals(q, 0).loads;
    let port: Vec<Terminal> = on
        .iter()
        .filter(|l| matches!(l, Terminal::Port { .. }))
        .cloned()
        .collect();
    let buffer = n.add_instance(t, "buf", "fix").unwrap();
    n.insert_buffer(t, &port, buffer, "1", "0").unwrap();
    let text = check(&n);
    assert!(text.contains("output q,"), "{text}");
    assert!(text.contains("reg fix_0;"), "{text}");
    assert!(text.contains("else fix_0 <= m;"), "{text}");
    assert!(text.contains("buf fix(q, fix_0);"), "{text}");
    n.remove_buffer(t, buffer, "1", "0").unwrap();
    assert_eq!(n.verilog(), before);
}

#[test]
fn drivers_of_a_wired_net_stay_combined_around_a_buffer() {
    let mut n = read(
        "module top(input a, b, output wor y, output z);
  wand n;
  assign y = a;
  assign y = b;
  assign n = a;
  assign n = b;
  buf g(z, n);
endmodule
",
    );
    let t = top(&n);
    let before = n.verilog();
    let y = n[t].net("y").unwrap();
    let port = n[t].terminals(y, 0).loads;
    let buffer = n.add_instance(t, "buf", "fix").unwrap();
    n.insert_buffer(t, &port, buffer, "1", "0").unwrap();
    let text = check(&n);
    assert!(text.contains("wor fix_0;"), "{text}");
    n.remove_buffer(t, buffer, "1", "0").unwrap();
    assert_eq!(n.verilog(), before);
    let gate = n[t].instance("g").unwrap();
    n.remove_buffer(t, gate, "1", "0").unwrap();
    let text = check(&n);
    assert!(text.contains("wand n;"), "{text}");
    assert!(text.contains("assign z = n;"), "{text}");
}

#[test]
fn logic_that_uses_a_part_of_a_net_keeps_it() {
    let mut n = read(
        "module top(input [1:0] a, output [1:0] y);
  wire [1:0] n;
  assign n = ~a;
  assign y = n;
endmodule
",
    );
    let t = top(&n);
    let y = n[t].net("y").unwrap();
    let net = n[t].net("n").unwrap();
    let buffer = n.add_instance(t, "buf", "fix").unwrap();
    let loads = n[t].terminals(net, 1).loads;
    n.insert_buffer(t, &loads, buffer, "1", "0").unwrap();
    check(&n);
    let other = n.add_instance(t, "buf", "other").unwrap();
    let port = n[t].terminals(y, 0).loads;
    n.insert_buffer(t, &port, other, "1", "0").unwrap();
    check(&n);
    // The driver of `a` in the logic is a port, and the logic reads two bits.
    let a = n[t].net("a").unwrap();
    let last = n.add_instance(t, "buf", "last").unwrap();
    let loads = n[t].terminals(a, 0).loads;
    let error = n.insert_buffer(t, &loads, last, "1", "0");
    assert_eq!(error, Err(EditError::Logic("a".into())));
}

const SHARED: &str =
    "module top(input clk, input [1:0] d, input [3:0] bus, output [3:0] x, output [3:0] y);
  count #(.STEP(3)) c0 (.clk(clk), .en(d[0]), .from(bus), .q(x));
  count c1 (.clk(clk), .en(1'b1), .from({d, 2'b01}), .q(y));
endmodule
module count #(parameter STEP = 1) (input clk, input en, input [3:0] from, output reg [3:0] q);
  function [3:0] next(input [3:0] v);
    next = v + STEP;
  endfunction
  always @(posedge clk) if (en) q <= next(from);
endmodule
";

#[test]
fn flattened_logic_gets_names_of_its_own() {
    let mut n = read(SHARED);
    let t = top(&n);
    n.flatten(t).unwrap();
    n.keep_only(&[t]).unwrap();
    let text = check(&n);
    let expected = "module top(
  input clk,
  input [1:0] d,
  input [3:0] bus,
  output [3:0] x,
  output [3:0] y
);
  localparam logic signed [31:0] \\c0.STEP = 3;
  function [3:0] \\c0.next (input [3:0] v);
    \\c0.next = v + \\c0.STEP ;
  endfunction
  localparam logic signed [31:0] \\c1.STEP = 1;
  function [3:0] \\c1.next (input [3:0] v);
    \\c1.next = v + \\c1.STEP ;
  endfunction
  reg [3:0] \\c0.q ;
  wire \\c1.en ;
  wire [3:0] \\c1.from ;
  reg [3:0] \\c1.q ;
  assign x = \\c0.q ;
  assign \\c1.en = 1'b1;
  assign \\c1.from = {d, 2'b01};
  assign y = \\c1.q ;
  always @(posedge clk) if (d[0]) \\c0.q <= \\c0.next (bus);
  always @(posedge clk) if (\\c1.en ) \\c1.q <= \\c1.next (\\c1.from );
endmodule
";
    assert_eq!(text, expected);
}

#[test]
fn a_local_name_does_not_hide_the_net_around() {
    let mut n = read(
        "module top(input [3:0] k, output y);
  any u (.a(k), .y(y));
endmodule
module any(input [3:0] a, output reg y);
  always @* begin : b
    integer k;
    y = 0;
    for (k = 0; k < 4; k = k + 1) y = y | a[k];
  end
endmodule
",
    );
    let t = top(&n);
    n.flatten(t).unwrap();
    let text = check(&n);
    assert!(text.contains("assign \\u.a = k;"), "{text}");
    assert!(text.contains("begin : \\u.b"), "{text}");
}

#[test]
fn an_inout_port_moves_only_onto_one_net() {
    let mut n = read(
        "module top(inout [1:0] pads, inout [1:0] both, input [1:0] d, input e);
  pad p0 (.io(pads[0]), .d(d[0]), .e(e));
  wide w0 (.io(both), .d(d), .e(e));
  wide w1 (.io({pads[1], both[0]}), .d(d), .e(e));
endmodule
module pad(inout io, input d, input e);
  assign io = e ? d : 1'bz;
endmodule
module wide(inout [1:0] io, input [1:0] d, input e);
  assign io = e ? d : 2'bz;
endmodule
",
    );
    let t = top(&n);
    let w1 = n[t].instance("w1").unwrap();
    let error = n.flatten_instance(t, w1);
    assert_eq!(error, Err(EditError::Logic("w1".into())));
    n.flatten(t).unwrap();
    assert_eq!(names(&n[t]), ["w1"]);
    let text = check(&n);
    assert!(text.contains("assign pads[0] = e ? d[0] : 1'bz;"), "{text}");
    assert!(text.contains("assign both = e ? d : 2'bz;"), "{text}");
}

#[test]
fn a_type_of_two_states_is_no_wire() {
    let mut n = read(
        "module top(input int a, input bit [3:0] b, output int y, output logic z);
  wide u (.a(a + 1), .b(b[1:0]), .y(y));
  assign z = ^a;
endmodule
module wide(input int a, input bit [1:0] b, output int y);
  assign y = a + b;
endmodule
",
    );
    let t = top(&n);
    let text = check(&n);
    assert!(text.contains("  input int a,\n  input bit [3:0] b,\n  output int y,\n  output z\n"));
    n.flatten(t).unwrap();
    let text = check(&n);
    assert!(
        text.contains("  int \\u.a ;\n  bit [1:0] \\u.b ;\n  int \\u.y ;\n"),
        "{text}"
    );
}

#[test]
fn types_and_memories_keep_their_declaration() {
    let mut n = read(
        "package p;
  typedef enum logic [1:0] {IDLE, RUN} state_t;
  localparam int DEPTH = 4;
endpackage
module top import p::*; (input logic clk, input logic [1:0] at, output logic [7:0] y);
  typedef struct packed {logic [3:0] hi; logic [3:0] lo;} pair_t;
  logic [7:0] mem [0:DEPTH-1];
  state_t state;
  pair_t pair;
  logic [1:0][3:0] parts;
  real ratio;
  initial ratio = 0.5;
  always_ff @(posedge clk) begin
    state <= state == IDLE ? RUN : IDLE;
    mem[at] <= pair;
    pair.lo <= parts[1];
  end
  leaf u (.s(state), .m(mem[2]), .n(parts[0]), .fixed(RUN), .y(y));
endmodule
module leaf import p::*; (input state_t s, input logic [7:0] m, input logic [3:0] n,
                          input state_t fixed, output logic [7:0] y);
  assign y = s == fixed ? m : {n, n};
endmodule
",
    );
    let t = top(&n);
    let m = &n[t];
    let widths = ["mem", "state", "pair", "parts"].map(|net| m[m.net(net).unwrap()].width);
    assert_eq!(widths, [32, 2, 8, 8]);
    assert_eq!(m.net("ratio"), None);
    assert_eq!(m.bit_name(m.net("mem").unwrap(), 9), "mem[2][1]");
    let text = check(&n);
    for part in [
        "  typedef struct packed {",
        "  logic [7:0] mem [0:3];\n",
        "  p::state_t state;\n",
        "  pair_t pair;\n",
        "  logic [1:0] [3:0] parts;\n",
        "  wire p::state_t u_fixed;\n",
        "  real ratio;\n",
        "  assign u_fixed = p::RUN;\n",
        "    .s(state),\n    .m(mem[2]),\n    .n(parts[0]),\n",
        "state <= state == p::IDLE ? p::RUN : p::IDLE;",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    assert!(!text.contains("import"), "{text}");
    n.flatten(t).unwrap();
    n.keep_only(&[t]).unwrap();
    assert_eq!(n[t].instances().count(), 0);
    check(&n);
}

#[test]
fn an_array_of_unknown_cells_is_one_instance() {
    let mut n = read(
        "module top(input clk, input [3:0] a, output [3:0] y, output [1:0] q);
  INV_X1 g[3:0] (.A(a), .Y(y));
  DFF #(.INIT(1)) r[0:1] (.CK(clk), .D(a[1:0]), .Q(q));
  TIE t[1:0] (.Y());
endmodule
",
    );
    let t = top(&n);
    let m = &n[t];
    assert_eq!(names(m), ["g", "r", "t[1]", "t[0]"]);
    let g = m.instance("g").unwrap();
    assert_eq!(m[g].range(), Some((3, 0)));
    assert_eq!(m[g].pin("A").unwrap().bits.len(), 4);
    assert_eq!(m[m.instance("r").unwrap()].pin("CK").unwrap().bits.len(), 1);
    n.set_cell(t, g, "INV_X2").unwrap();
    assert_eq!(n.set_cell(t, g, "not"), Err(EditError::Array("g".into())));
    n.rename_instance(t, g, "inverters").unwrap();
    let text = check(&n);
    assert!(
        text.contains("  INV_X2 inverters [3:0] (\n    .A(a),"),
        "{text}"
    );
    assert!(
        text.contains("  DFF #(.INIT(1)) r [0:1] (\n    .CK(clk),"),
        "{text}"
    );
}

#[test]
fn a_path_keeps_an_instance_and_its_names() {
    let mut n = read(
        "module top(input clk, output [3:0] y, output z);
  sub u (.clk(clk));
  assign y = u.count + 1;
  sub other (.clk(clk));
  assign z = other.w;
endmodule
module sub(input clk);
  reg [3:0] count;
  wire w;
  INV i (.A(count[0]), .Y(w));
  always @(posedge clk) count <= count + 1;
endmodule
",
    );
    let t = top(&n);
    let u = n[t].instance("u").unwrap();
    assert_eq!(
        n.flatten_instance(t, u),
        Err(EditError::NamedInText("u".into()))
    );
    let sub = n.module("sub").unwrap();
    let count = n[sub].net("count").unwrap();
    let error = n.rename_net(sub, count, "c");
    assert_eq!(error, Err(EditError::NamedInText("count".into())));
    let i = n[sub].instance("i").unwrap();
    n.set_cell(sub, i, "INV_X2").unwrap();
    check(&n);
}

#[test]
fn an_instance_with_an_interface_is_logic_and_its_module_text() {
    let mut n = read(
        "interface bus; logic [3:0] d; endinterface
module top(input [3:0] a, output [3:0] y, output z);
  bus b ();
  assign b.d = a;
  taker t (.b(b), .y(y));
  INV i (.A(a[0]), .Y(z));
endmodule
module taker(bus b, output [3:0] y);
  assign y = b.d;
endmodule
",
    );
    let t = top(&n);
    assert_eq!(names(&n[t]), ["i"]);
    assert_eq!(logic(&n[t]).len(), 3);
    let taker = n.module("taker").unwrap();
    assert!(n[taker].is_text());
    assert_eq!(
        n.remove_module(taker),
        Err(EditError::InUse("taker".into()))
    );
    assert_eq!(n.tops(), [t]);
    n.flatten(t).unwrap();
    check(&n);
}

#[test]
fn a_gate_with_a_delay_and_a_primitive_are_logic() {
    let n = read(
        "primitive sel(output y, input a, input b);
  table 0 ? : 0; 1 0 : 0; 1 1 : 1; endtable
endprimitive
module top(input a, input b, output x, output y, output z);
  and #1 slow (x, a, b);
  sel p (y, a, b);
  and fast (z, a, b);
endmodule
",
    );
    let m = &n[top(&n)];
    assert_eq!(names(m), ["fast"]);
    assert_eq!(logic(m), ["and #1 slow (x, a, b);", "sel p (y, a, b);"]);
    assert_eq!(ends(m, "x")[0], ["logic 0"]);
    check(&n);
}

#[test]
fn a_copy_of_a_module_has_logic_of_its_own() {
    let mut n = read(SHARED);
    let t = top(&n);
    n.uniquify(t).unwrap();
    let c1 = n[t].instance("c1").unwrap();
    let Cell::Module(cell) = n[t][c1].cell else {
        panic!("an instance of a module");
    };
    let from = n[cell].net("from").unwrap();
    n.remove_port(cell, "from").unwrap();
    n.rename_net(cell, from, "start").unwrap();
    n.add_port(cell, "load", Direction::In, 1).unwrap();
    let load = n[cell].net("load").unwrap();
    let to = n[cell].net("start").unwrap();
    let bit = [NetBit::Net(load, 0)];
    n.add_assign(cell, &[NetBit::Net(to, 0)], &bit).unwrap();
    let text = check(&n);
    assert!(
        text.contains("next(start)") && text.contains("next(from)"),
        "{text}"
    );
}
