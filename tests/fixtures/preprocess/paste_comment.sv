// @test: preprocess
// @desc: a comment whose delimiters are pasted together is a comment after expansion
// @lrm: 22.5.1, 5.4
`define FF(q, d, clr) \
  /``* synopsys sync_set_reset `"clr`" *``/ \
  always_ff @(posedge clk) q <= clr ? '0 : d;
module m (input logic clk, rst, d, output logic q);
  `FF(q, d, rst)
endmodule
