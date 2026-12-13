// @test: dataflow
// @desc: q_noreset is listed as a register without reset; q_reset (async reset rst_n) is not
// @lrm: VLX-DATAFLOW
// @top: top
module top (input logic clk, rst_n, d, output logic q_reset, q_noreset);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q_reset <= 1'b0;
    else        q_reset <= d;

  always_ff @(posedge clk)
    q_noreset <= d;
endmodule
