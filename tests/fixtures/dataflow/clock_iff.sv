// @test: dataflow
// @desc: the condition after iff enables the register, and an event control that starts the block of an always is its clock
// @lrm: VLX-DATAFLOW, 9.4.2, 9.4.2.3
// @top: top
module top (
  input  logic clk, rst, en, d,
  output logic q, with_reset, inner, inner_iff
);
  always @(posedge clk iff en) q <= d;
  always_ff @(posedge clk iff en)
    if (rst) with_reset <= 1'b0;
    else with_reset <= d;
  always begin
    @(posedge clk) inner <= d;
  end
  always begin : named
    @(posedge clk iff !rst);
    inner_iff <= d;
  end
endmodule
