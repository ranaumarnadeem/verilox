// @test: parse
// @desc: a syntax error inside expanded macro text points at the use and the definition
// @lrm: VLX-DIAG, 22.5.1
// @expect: error
// @diag: E-EXPECTED-TOKEN
`define BAD_ASSIGN(lhs, rhs) assign lhs = rhs +;
module m (input logic a, output logic y);
  `BAD_ASSIGN(y, a)
endmodule
