// @test: dataflow
// @desc: never_read is driven from a and b but has no load
// @lrm: VLX-DATAFLOW
// @top: top
// @diag: N-UNUSED
module top (input logic a, b, output logic y);
  logic never_read;
  assign never_read = a | b;
  assign y = a & b;
endmodule
