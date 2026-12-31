// SPDX-License-Identifier: Apache-2.0
//! Netlists of small designs: what they hold and how they are written.

use verilox::elab::Direction;
use verilox::netlist::{Cell, NetBit, Netlist, NetlistError};
use verilox::value::Bit;
use verilox::{compile, Sources};

#[allow(clippy::unwrap_used)] // only tests call it
fn read(text: &str) -> Result<Netlist, NetlistError> {
    let mut sources = Sources::default();
    sources.texts.push(("top.sv".to_string(), text.to_string()));
    sources.blackbox_unknown = true;
    compile(&sources).unwrap().netlist()
}

const COUNTER: &str = "module top(input clk, input [1:0] d, output [1:0] q);
  wire n;
  INV #(.SIZE(2)) u1 (.A(d[0]), .Y(n));
  DFF r0 (.D(n), .Q(q[0]));
  DFF r1 (.D(1'b1), .Q());
  assign q[1] = d[1];
endmodule
";

#[test]
fn nets_pins_and_cells_are_found_by_name() {
    let netlist = read(COUNTER).unwrap();
    let top = netlist.module("top").unwrap();
    assert_eq!(netlist.tops(), [top]);
    assert_eq!(netlist.module("none"), None);
    let top = &netlist[top];
    assert!(!top.is_text());
    let ports: Vec<_> = top.ports().iter().map(|p| (&*p.name, p.width)).collect();
    assert_eq!(ports, [("clk", 1), ("d", 2), ("q", 2)]);
    assert_eq!(top.port("q").unwrap().direction, Direction::Out);
    let (n, d) = (top.net("n").unwrap(), top.net("d").unwrap());
    let inv = &top[top.instance("u1").unwrap()];
    assert_eq!(inv.cell, Cell::Undefined("INV".into()));
    assert_eq!(inv.parameters[0].name, "SIZE");
    assert_eq!(inv.parameters[0].value, "2");
    assert_eq!(inv.pin("A").unwrap().bits, [NetBit::Net(d, 0)]);
    assert_eq!(inv.pin("Y").unwrap().bits, [NetBit::Net(n, 0)]);
    assert_eq!(inv.pin("Z"), None);
    let on_n: Vec<_> = top.connections(n).collect();
    let on_n: Vec<_> = on_n
        .iter()
        .map(|c| (&*top[c.instance].name, c.pin))
        .collect();
    assert_eq!(on_n, [("u1", "Y"), ("r0", "D")]);
    let r1 = &top[top.instance("r1").unwrap()];
    assert_eq!(r1.pin("D").unwrap().bits, [NetBit::Const(Bit::One)]);
    assert!(r1.pin("Q").unwrap().bits.is_empty());
    let q = top.net("q").unwrap();
    let [assign] = top.assigns() else {
        panic!("one assignment");
    };
    assert_eq!(assign.target, [NetBit::Net(q, 1)]);
    assert_eq!(assign.value, [NetBit::Net(d, 1)]);
}

#[test]
fn a_connection_names_the_bits_of_the_pin_and_of_the_net() {
    let netlist = read(
        "module top(input [7:0] a);
  CELL u (.A({a[5:4], a[0]}));
endmodule
",
    )
    .unwrap();
    let top = &netlist[netlist.tops()[0]];
    let connections = top.connections(top.net("a").unwrap());
    let bits: Vec<_> = connections.map(|c| (c.bit, c.net_bit)).collect();
    assert_eq!(bits, [(0, 0), (1, 4), (2, 5)]);
}

#[test]
fn a_module_with_a_process_has_nets_and_logic() {
    let netlist = read(
        "module top(input clk, input d, output q);
  ff #(1) u (.clk, .d, .q);
endmodule
module ff #(parameter W = 2) (input clk, input [W-1:0] d, output reg [W-1:0] q);
  always @(posedge clk) q <= d;
endmodule
",
    )
    .unwrap();
    let ff = netlist.module("ff").unwrap();
    assert!(!netlist[ff].is_text());
    assert_eq!(netlist[ff].nets().count(), 3);
    assert_eq!(netlist[ff].logic().len(), 1);
    let q = netlist[ff].port("q").unwrap();
    assert_eq!((q.width, q.net), (1, netlist[ff].net("q")));
    let top = &netlist[netlist.tops()[0]];
    assert!(!top.is_text());
    assert_eq!(top[top.instance("u").unwrap()].cell, Cell::Module(ff));
    assert!(netlist.verilog().contains("always @(posedge clk)"));
}

#[test]
fn equal_instances_share_a_module() {
    let netlist = read(
        "module top(input [2:0] a, output [2:0] y);
  buffer #(1) u0 (.a(a[0]), .y(y[0]));
  buffer #(1) u1 (.a(a[1]), .y(y[1]));
  buffer #(2) u2 (.a(a[2:1]), .y());
endmodule
module buffer #(parameter W = 1) (input [W-1:0] a, output [W-1:0] y);
  assign y = a;
endmodule
",
    )
    .unwrap();
    let names: Vec<_> = netlist.modules().map(|(_, m)| &*m.name).collect();
    assert_eq!(names, ["top", "buffer__W_1", "buffer__W_2"]);
}

#[test]
fn the_verilog_of_every_kind_of_connection() {
    let netlist = read(
        "(* top *) module top(input signed [3:0] s, input [0:3] up, inout pad, output [7:0] y);
  (* keep = 1, note = \"a b\" *) wire \\a.b ;
  wire [5:0] w;
  sub by_name (.wide(s), .narrow(w), .pad(pad));
  sub ends (.wide({up[1:2], 2'b0z, {2{up[3]}}}), .narrow({w[5], w[9], w[4]}), .pad());
  PAIR by_place (\\a.b , pad);
  FILL none ();
  assign {y[7], y[3:0]} = {\\a.b , up};
endmodule
module sub(input [7:0] wide, output [2:0] narrow, inout pad);
  assign narrow = wide[2:0];
endmodule
",
    )
    .unwrap();
    let expected = "(* top *)
module top(
  input signed [3:0] s,
  input [0:3] up,
  inout pad,
  output [7:0] y
);
  (* keep = 1, note = \"a b\" *)
  wire \\a.b ;
  wire [5:0] w;
  wire [0:0] open_1;
  assign {y[7], y[3:0]} = {\\a.b , up};
  assign w[5:3] = 3'b000;
  PAIR by_place(\\a.b , pad);
  FILL none();
  sub by_name(
    .wide({s[3], s[3], s[3], s[3], s}),
    .narrow(w[2:0]),
    .pad(pad)
  );
  sub ends(
    .wide({2'b00, up[1:2], 2'b0z, up[3], up[3]}),
    .narrow({w[5], open_1, w[4]}),
    .pad()
  );
endmodule

module sub(
  input [7:0] wide,
  output [2:0] narrow,
  inout pad
);
  assign narrow = wide[2:0];
endmodule
";
    assert_eq!(netlist.verilog(), expected);
    assert_eq!(read(expected).unwrap().verilog(), expected);
}

#[test]
fn a_parameter_read_by_path_stays_in_its_module() {
    let netlist = read(
        "module top(output [3:0] y);
  sub #(5) u ();
  assign y = u.W + 1;
endmodule
module sub #(parameter W = 2) ();
endmodule
",
    )
    .unwrap();
    assert!(netlist
        .verilog()
        .contains("localparam logic signed [31:0] W = 5;"));
}

#[test]
fn a_design_with_errors_has_no_netlist() {
    let error = read("module top(output y); assign y = z.q; endmodule").unwrap_err();
    assert_eq!(error, NetlistError::Errors);
    assert_eq!(error.to_string(), "the design has errors");
}
