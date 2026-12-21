// @test: elab
// @desc: enum constants, variables of the same type, casts, conditional operators and enum parameters assign to an enum variable without errors
// @lrm: 6.19.3
// @top: top
typedef enum logic [1:0] {IDLE, RUN, DONE} state_t;

module top #(parameter state_t START = RUN) (input logic go, input logic [1:0] d, output state_t y);
  state_t s, t, u, v;
  always_comb begin
    s = IDLE;
    t = s;
    u = state_t'(d);
    v = go ? RUN : START;
    y = (go) ? v : t;
  end
endmodule
