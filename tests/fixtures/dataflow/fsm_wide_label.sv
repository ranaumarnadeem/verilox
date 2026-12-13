// @test: dataflow
// @desc: a case label wider than the 2-bit state with bits the state cannot have never matches, so the next label decides state 1
// @lrm: VLX-DATAFLOW, 12.5, 11.8.2
// @top: top
module top (input logic clk, rst, go, output logic [1:0] state);
  always_ff @(posedge clk)
    if (rst) state <= 2'd0;
    else case (state)
      2'd0: if (go) state <= 2'd1;
      3'd5: state <= 2'd2;
      2'd1: state <= 2'd3;
      default: state <= 2'd0;
    endcase
endmodule
