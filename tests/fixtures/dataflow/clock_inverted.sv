// @test: dataflow
// @desc: a rising edge of an inverted clock is a falling edge of the clock and the reverse; two edges of one clock are both edges
// @lrm: VLX-DATAFLOW, 9.4.2
// @top: top
module top (input logic clk, d, output logic a, b, c, e);
  always_ff @(posedge ~clk) a <= d;
  always_ff @(negedge !clk) b <= d;
  always_ff @(posedge ~(~clk)) c <= d;
  always_ff @(posedge clk or negedge clk) e <= d;
endmodule
