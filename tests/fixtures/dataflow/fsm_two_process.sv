// @test: dataflow
// @desc: enum state register with a separate next-state process; states named by their enum constants, staying is not a transition
// @lrm: VLX-DATAFLOW, 6.19, 12.5
// @top: top
module top (
  input  logic clk, rst_n, start, done,
  output logic busy
);
  typedef enum logic [1:0] {IDLE, RUN, WAIT, STOP} state_t;
  state_t state, next;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) state <= IDLE;
    else state <= next;
  always_comb begin
    next = state;
    case (state)
      IDLE: if (start) next = RUN;
      RUN:  if (done) next = WAIT;
            else if (!start) next = IDLE;
      WAIT: next = IDLE;
      default: next = IDLE;
    endcase
  end
  assign busy = state != IDLE;
endmodule
