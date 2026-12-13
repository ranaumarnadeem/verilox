// @test: dataflow
// @desc: loop_p and loop_q drive each other through continuous assigns (loop_p -> loop_q -> loop_p)
// @lrm: VLX-DATAFLOW
// @top: top
// @expect: warning
// @diag: W-COMB-LOOP
module top (input logic a, output logic y);
  logic loop_p, loop_q;
  assign loop_p = a & loop_q;
  assign loop_q = ~loop_p;
  assign y = loop_q;
endmodule
