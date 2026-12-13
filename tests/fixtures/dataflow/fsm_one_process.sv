// @test: dataflow
// @desc: state machine in one clocked case without a reset; the first case arm is not taken for a synchronous reset, the default arm leaves every other state
// @lrm: VLX-DATAFLOW, 12.5
// @top: top
module top (input logic clk, go, output logic [1:0] state);
  localparam A = 0, B = 1, C = 2;
  always_ff @(posedge clk)
    case (state)
      A: if (go) state <= B;
      B: state <= C;
      default: state <= A;
    endcase
endmodule
