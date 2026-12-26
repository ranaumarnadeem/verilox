// @test: dataflow
// @desc: bits without a driver that a module below reads, that wait as a clock and that address a memory, W-UNDRIVEN; bits that the module below does not read are not reported
// @lrm: VLX-DATAFLOW, 23.3.3, 11.5.1
// @top: top
// @expect: warning
// @diag: W-UNDRIVEN
module reader (input logic [3:0] i, output logic o);
  assign o = ^i[2:0];
endmodule
module top (
  input logic [1:0] a, input logic clk, output logic x, q, output logic [1:0] m
);
  logic [3:0] p;
  logic [1:0] clocks, address;
  logic [1:0] mem [4];
  assign p[1:0] = a;
  assign clocks[0] = clk;
  assign address[0] = a[0];
  reader u (.i(p), .o(x));
  always_ff @(posedge clocks[1]) q <= a[0];
  always_ff @(posedge clocks[0]) mem[address] <= a;
  assign m = mem[a];
endmodule
