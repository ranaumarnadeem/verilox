// @test: preprocess
// @desc: a paste right after a pasted comment opener keeps the tokens before the comment
// @lrm: 22.5.1, 5.4
`define REG(q, note) \
  logic q; /``* ``note *``/ \
  always_ff @(posedge clk) q <= d;
`define ZERO 0 /``* ``*``/
module m (input logic clk, d, output logic y);
  `REG(r, state)
  assign y = r | `ZERO;
endmodule
