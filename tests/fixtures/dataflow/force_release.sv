// @test: dataflow
// @desc: procedural assign and force give an unknown value, also to a signal of another instance; W-UNFOLLOWED for them, deassign and release
// @lrm: VLX-DATAFLOW, 10.6.1, 10.6.2
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
// @diag: W-MULTI-DRIVER
// @diag: W-LATCH-INFERRED
module cell_ff (input logic clk, d, output logic q);
  always_ff @(posedge clk) q <= d;
endmodule

module top (input logic clk, d, test, output logic q, r);
  cell_ff u_ff (.*);
  always @(test)
    if (test) force u_ff.q = 1'b0;
    else release u_ff.q;
  always @(test, d)
    if (test) assign r = d;
    else deassign r;
endmodule
