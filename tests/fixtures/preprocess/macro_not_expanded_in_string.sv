// @test: preprocess
// @desc: a macro name inside a string literal is not expanded
// @lrm: 22.5.1
`define NAME expanded
module m;
  localparam string S = "`NAME stays literal";
endmodule
