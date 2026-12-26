// @test: dataflow
// @desc: a state machine whose state is stored by nested flip-flop modules with an enable and a clear is found in the parent
// @lrm: VLX-DATAFLOW, 23.3.3
// @top: top
module dff #(parameter W = 1) (input logic [W-1:0] din, input logic clk, rst_n,
                               output logic [W-1:0] dout);
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) dout <= '0; else dout <= din;
endmodule

module dffsc #(parameter W = 1) (input logic [W-1:0] din, input logic en, clear, clk, rst_n,
                                 output logic [W-1:0] dout);
  logic [W-1:0] next;
  assign next = {W{~clear}} & (en ? din : dout);
  dff #(W) ff (.din(next), .*);
endmodule

module top (input logic clk, rst_n, go, stop, en, clear, output logic busy);
  typedef enum logic [1:0] {IDLE, RUN, DONE} state_t;
  state_t [1:0] state, next;
  for (genvar i = 0; i < 2; i++) begin : g
    always_comb begin
      next[i] = IDLE;
      case (state[i])
        IDLE: next[i] = go ? RUN : IDLE;
        RUN: next[i] = stop ? DONE : RUN;
        default: ;
      endcase
    end
  end
  dffsc #(2) low_ff (.din(next[0]), .dout({state[0]}), .*);
  dffsc #(2) high_ff (.din(next[1]), .dout({state[1]}), .*);
  assign busy = state[0] == RUN;
endmodule
