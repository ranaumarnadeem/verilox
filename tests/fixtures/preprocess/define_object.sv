// @test: preprocess
// @desc: object-like macros, a macro referencing another macro, and `undef
// @lrm: 22.5.1, 22.5.2
`define WIDTH 8
`define DEPTH (`WIDTH * 2)
module m (input logic [`WIDTH-1:0] a, output logic [`DEPTH-1:0] y);
  assign y = {a, a};
endmodule
`undef WIDTH
