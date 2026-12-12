// @test: preprocess
// @desc: use of an undefined macro is an error with the macro name in the message
// @lrm: 22.5.1
// @expect: error
// @diag: E-MACRO-UNDEFINED
module m;
  logic [`NOT_DEFINED-1:0] x;
endmodule
