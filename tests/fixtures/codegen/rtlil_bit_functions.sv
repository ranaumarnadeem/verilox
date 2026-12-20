// @test: codegen
// @desc: $countones, $onehot, $onehot0, $clog2 and $isunknown of signals become cells
// @lrm: VLX-RTLIL, 20.8.1, 20.9
// @top: top
module top (input logic [7:0] a, input logic [4:0] b, input logic c, output int n, k, j, output logic h1, h2, h3, u);
  assign n = $countones(a) + $countones(c);
  assign k = $clog2(a);
  assign j = $clog2(b) + $clog2(c);
  assign h1 = $onehot(a);
  assign h2 = $onehot0(b);
  assign h3 = $onehot(c);
  assign u = $isunknown(a);
endmodule
