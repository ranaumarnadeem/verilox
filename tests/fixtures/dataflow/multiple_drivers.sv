// @test: dataflow
// @desc: two continuous assigns to the same wire bits is legal but warns (on a logic variable it is an error)
// @lrm: VLX-DATAFLOW, 10.3
// @top: top
// @expect: warning
// @diag: W-MULTI-DRIVER
module top (input logic a, b, output wire y);
  assign y = a;
  assign y = b;
endmodule
