// @test: dataflow
// @desc: the clock is the edge the block does not test, wherever it is listed, also for a register that keeps its value in reset or loads the reset value; no clock when two edges are left
// @lrm: VLX-DATAFLOW, 9.4.2
// @top: top
module top (
  input  logic clk, rst_n, set, d,
  output logic q, kept, zero, unclear
);
  always_ff @(negedge rst_n or posedge set or posedge clk)
    if (!rst_n) q <= 1'b0;
    else if (set) q <= 1'b1;
    else begin
      q <= d;
      kept <= d;
    end
  always_ff @(negedge rst_n or posedge clk)
    if (!rst_n) zero <= 1'b0;
    else zero <= 1'b0;
  always_ff @(posedge clk or posedge set) unclear <= d;
endmodule
