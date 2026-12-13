// @test: dataflow
// @desc: fan-in cone of y is {r, c}: it stops at register r and does not reach a or b
// @lrm: VLX-DATAFLOW
// @top: top
module top (input logic clk, a, b, c, output logic y);
  logic r;
  always_ff @(posedge clk) r <= a & b;
  assign y = r | c;
endmodule
