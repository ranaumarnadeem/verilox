// @test: preprocess
// @desc: a macro whose body ends inside another macro's argument list and uses itself there is recursion, reported once, not expanded level after level
// @lrm: 22.5.1
// @expect: error
// @diag: E-MACRO-RECURSION
`define DECL(t, n) wire t n;
`define REC `DECL(`REC, w
module m;
  `REC)
  wire ok;
endmodule
