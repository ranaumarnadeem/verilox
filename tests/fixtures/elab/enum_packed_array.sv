// @test: elab
// @desc: a packed array of an enum type takes values that are not of the enum type, as a whole and in a pattern
// @lrm: 6.19.3, 7.4.1
// @top: top
module top (input logic [3:0] a, output logic [3:0] y, z);
  typedef enum logic [1:0] {IDLE, RUN} state_t;
  state_t s;
  state_t [1:0] v, w;
  assign s = state_t'(a[1:0]);
  assign v = {s, IDLE};
  assign w = a;
  assign y = v;
  assign z = w;
endmodule
