// @test: preprocess
// @desc: a macro used inside its own `" string is recursion, reported once at the use in the body; the rest of the file preprocesses
// @lrm: 22.5.1
// @expect: error
// @diag: E-MACRO-RECURSION
`define STR(x) `"x `STR(x)`"
module m;
  string s = `STR(hi);
  wire w;
endmodule
