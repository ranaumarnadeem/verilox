// @test: lex
// @desc: a newline inside a string literal ends it with an error
// @lrm: 5.9
// @expect: error
// @diag: E-UNTERMINATED-STRING
module m;
  localparam string S = "no closing quote;
endmodule
