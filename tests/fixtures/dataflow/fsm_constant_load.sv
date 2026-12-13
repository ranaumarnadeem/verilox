// @test: dataflow
// @desc: after an asynchronous reset, a constant loaded under one signal (start) is a transition from every other state, not a reset that hides them
// @lrm: VLX-DATAFLOW, 9.2.2.4
// @top: top
module top (input logic clk, rst_n, start, done, output logic [1:0] state);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) state <= 2'd0;
    else if (start) state <= 2'd1;
    else case (state)
      2'd1: if (done) state <= 2'd2;
      2'd2: state <= 2'd0;
      default: state <= state;
    endcase
endmodule
