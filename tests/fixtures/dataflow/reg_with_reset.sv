// @test: dataflow
// @desc: register q: clock clk posedge, async reset rst_n active low to 0, enable en, next d
// @lrm: VLX-DATAFLOW, 9.2.2.4
// @top: top
module top (input logic clk, rst_n, en, input logic [3:0] d, output logic [3:0] q);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n)  q <= '0;
    else if (en) q <= d;
endmodule
