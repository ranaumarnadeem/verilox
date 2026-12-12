// @test: lex
// @desc: digit 2 is not valid in a binary literal
// @lrm: 5.7.1
// @expect: error
// @diag: E-BAD-DIGIT
module m;
  localparam logic [3:0] X = 4'b102;
endmodule
