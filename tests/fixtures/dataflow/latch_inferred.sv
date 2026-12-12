// @test: dataflow
// @desc: incomplete assignment in always_comb infers a latch and warns
// @lrm: VLX-DATAFLOW, 9.2.2.2
// @top: top
// @expect: warning
// @diag: W-LATCH-INFERRED
module top (input logic en, d, output logic q);
  always_comb
    if (en) q = d;
endmodule
