// @test: codegen
// @desc: array reduction methods wrap at the element width, also inside a wider expression
// @lrm: VLX-RTLIL, 7.12.3
// @top: top
module top (input logic signed [3:0] a [0:2], input logic [3:0] b [3], output logic signed [3:0] s, p, output logic [3:0] x, o, n, output logic [7:0] w);
  localparam logic [3:0] P [3] = '{4'd1, 4'd2, 4'd3};
  assign s = a.sum();
  assign p = a.product;
  assign x = b.xor();
  assign o = b.or();
  assign n = b.and();
  assign w = a.sum() + P.sum() + P.product();
endmodule
