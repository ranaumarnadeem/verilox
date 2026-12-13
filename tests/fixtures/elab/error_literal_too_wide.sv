// @test: elab
// @desc: a sized literal wider than 2^24 - 1 bits is an error and its value is unknown, so nothing that wide is built
// @lrm: 5.7.1
// @expect: error
// @diag: E-BAD-LITERAL-SIZE
// @top: top
module top (output logic y);
  localparam P = 20000000'h1;
  localparam Q = 99999999999999999999999'h1;
  assign y = P[0];
endmodule
