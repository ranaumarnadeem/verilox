// @test: parse
// @desc: blocking and nonblocking assignments, intra-assignment delay and event control
// @lrm: 10.4
// @diag: N-NONSYNTH
module m (input logic clk, a, output logic b, c, d);
  always_comb b = a;
  always_ff @(posedge clk) c <= a;
  always @(posedge clk) d <= #1 a;
  initial d = @(posedge clk) a;
endmodule
