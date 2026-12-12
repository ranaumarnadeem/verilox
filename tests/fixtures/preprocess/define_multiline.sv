// @test: preprocess
// @desc: backslash line continuation joins a multi-line macro body
// @lrm: 22.5.1
`define FLOP(clk, d, q) \
  always_ff @(posedge clk) \
    q <= d;
module m (input logic clk, a, output logic b);
  `FLOP(clk, a, b)
endmodule
