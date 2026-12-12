// @test: lex
// @desc: a non-ASCII character in code is an error, the rest of the line still lexes
// @lrm: 5.3
// @expect: error
// @diag: E-UNEXPECTED-CHAR
module m (input logic a, output logic y);
  assign y = a § 1'b1;
endmodule
