// @test: preprocess
// @desc: passing more arguments than the macro declares is an error
// @lrm: 22.5.1
// @expect: error
// @diag: E-MACRO-ARGS
`define ADD(a, b) ((a) + (b))
module m;
  localparam int P = `ADD(1, 2, 3);
endmodule
