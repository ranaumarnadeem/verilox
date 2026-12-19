// @test: codegen
// @desc: an interface becomes wires and logic in the module that instantiates it, and one port per modport member in the modules it is passed to
// @lrm: VLX-RTLIL, 25.3, 25.5
// @top: top
interface bus_if (input logic clk);
  logic [7:0] data;
  logic valid;
  logic [7:0] seen;
  always_ff @(posedge clk) if (valid) seen <= data;
  modport src (output data, output valid, input seen);
  modport dst (input data, input valid);
endinterface

module leaf (bus_if.src b, input logic [7:0] a, input logic en);
  assign b.data = a;
  assign b.valid = en;
endmodule

module mid (bus_if.src b, input logic [7:0] a, input logic en);
  leaf l (.b(b), .a(a), .en(en));
endmodule

module sink (bus_if.dst b, output logic [7:0] y);
  assign y = b.valid ? b.data : '0;
endmodule

module top (input logic clk, input logic [7:0] a, input logic en, output logic [7:0] y, s);
  bus_if bus (.clk(clk));
  mid m (.b(bus), .a(a), .en(en));
  sink k (.b(bus), .y(y));
  assign s = bus.seen;
endmodule
