// @test: dataflow
// @desc: transition conditions that compare multi-bit or signed values are kept as written, not reduced to the truth of their operands
// @lrm: VLX-DATAFLOW, 11.4.5, 11.8.2
// @top: top
module top (
  input  logic clk, rst,
  input  logic [3:0] x, c,
  input  logic signed s,
  output logic [1:0] state
);
  always_ff @(posedge clk)
    if (rst) state <= 2'd0;
    else case (state)
      2'd0: if ((x | 4'd1) == 4'd1) state <= 2'd1;
      2'd1: if (((x | 4'd2) & c) != 4'd0) state <= 2'd2;
      2'd2: if (s == 1) state <= 2'd3;
      default: state <= 2'd0;
    endcase
endmodule
