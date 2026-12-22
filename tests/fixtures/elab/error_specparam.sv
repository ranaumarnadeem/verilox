// @test: elab
// @desc: a specparam in the value of a parameter or localparam is an error; in another specparam it is not
// @lrm: 6.20.5
// @top: top
// @expect: error
// @diag: E-SPECPARAM
module top (input logic a, output logic y);
  specparam delay = 50;
  specparam twice = 2 * delay;
  parameter p = delay + 2;
  localparam q = 1 + twice;
  localparam r = 3;
  parameter s = r + 1;
  assign y = a;
endmodule
