// @test: elab
// @desc: unassigned enum names take the previous value plus one: 0, 5, 6, 12, 13
// @lrm: 6.19
// @top: top
module top (input logic [3:0] raw, output logic is_done);
  typedef enum logic [3:0] {IDLE, RUN = 4'd5, WAIT, STOP = 4'd12, DONE} state_t;
  localparam int V_IDLE = IDLE;  // 0
  localparam int V_RUN  = RUN;   // 5
  localparam int V_WAIT = WAIT;  // 6
  localparam int V_STOP = STOP;  // 12
  localparam int V_DONE = DONE;  // 13
  state_t s;
  assign s = state_t'(raw);
  assign is_done = s == DONE;
endmodule
