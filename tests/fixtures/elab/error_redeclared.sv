// @test: elab
// @desc: a variable declared again as a net, and an ANSI port declared again in the body, are errors; the first declaration stays and elaboration continues
// @lrm: 6.5, 23.2.2
// @top: top
// @expect: error
// @diag: E-REDECLARED
module top (input logic a, output logic y);
  logic v;
  wire v;
  logic a;
  assign v = a;
  assign y = v;
endmodule
