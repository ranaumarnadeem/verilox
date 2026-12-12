// @test: elab
// @desc: instance of an undefined module is an error unless unknown modules are black-boxed
// @lrm: 23.3
// @top: top
// @expect: error
// @diag: E-UNKNOWN-MODULE
module top (input logic a, output logic y);
  missing_cell u0 (.a(a), .y(y));
endmodule
