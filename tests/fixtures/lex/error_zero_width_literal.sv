// @test: lex
// @desc: a sized literal with size 0 is an error
// @lrm: 5.7.1
// @expect: error
// @diag: E-BAD-LITERAL-SIZE
module m;
  localparam logic X = 0'h1;
endmodule
