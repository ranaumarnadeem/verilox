// @test: dataflow
// @desc: never_driven is read by y but has no driver
// @lrm: VLX-DATAFLOW
// @top: top
// @expect: warning
// @diag: W-UNDRIVEN
module top (input logic a, output logic y);
  logic never_driven;
  assign y = a & never_driven;
endmodule
