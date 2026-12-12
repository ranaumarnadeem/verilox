// @test: parse
// @desc: always_ff with async reset, always_comb, always_latch and always @*
// @lrm: 9.2.2
module m (input logic clk, rst_n, en, d, output logic q, c, l);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q <= 1'b0;
    else        q <= d;
  always_comb c = d & en;
  always_latch if (en) l = d;
  always @* begin end
endmodule
