// @test: parse
// @desc: edge lists with or and commas, edge keyword, @*, @(*) and iff
// @lrm: 9.4.2
module m (input logic clk, rst_n, en, a, b, output logic q0, q1, q2, q3);
  always @(posedge clk or negedge rst_n) q0 <= a;
  always @(posedge clk, negedge rst_n)   q1 <= b;
  always @(edge a)                      q2 <= b;
  always @(posedge clk iff en)           q3 <= a;
endmodule
