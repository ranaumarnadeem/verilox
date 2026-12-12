// @test: lex
// @desc: a block comment without */ runs to end of file and is an error
// @lrm: 5.4
// @expect: error
// @diag: E-UNTERMINATED-COMMENT
module m;
endmodule
/* never closed
