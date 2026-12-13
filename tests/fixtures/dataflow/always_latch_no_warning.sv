// @test: dataflow
// @desc: always_latch infers latch q (enable en, data d) and, being intentional, raises no latch warning
// @lrm: VLX-DATAFLOW, 9.2.2.3
// @top: top
module top (input logic en, d, output logic q);
  always_latch
    if (en) q <= d;
endmodule
