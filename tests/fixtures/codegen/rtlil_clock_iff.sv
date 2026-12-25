// @test: codegen
// @desc: rtlil of a clock with iff loads the register only when the condition holds; an event control inside the block is a clock
// @lrm: VLX-RTLIL, 9.4.2.3
// @top: top
module top (input logic clk, en, d, output logic q, r);
  always_ff @(posedge clk iff en) q <= d;
  always begin
    @(negedge clk);
    r <= d;
  end
endmodule
