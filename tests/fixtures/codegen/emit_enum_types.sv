// @test: codegen
// @desc: elaborated output casts the values of enum parameters, declares the constants of an enum without a name and keeps the element type of packed arrays
// @lrm: VLX-EMIT, 6.19, 6.19.3, 7.4.1
// @top: top
package p;
  typedef enum logic [1:0] {OFF, SLOW, FAST} mode_t;
endpackage

module top #(parameter p::mode_t M = p::FAST) (input logic [1:0] a, output p::mode_t y, z, output logic s);
  p::mode_t [1:0] v;
  enum logic {READY, STALL} state, next;
  assign v = {M, p::mode_t'(a)};
  always_comb begin
    state = a[0] ? READY : STALL;
    next = state;
  end
  assign y = v[1];
  assign z = v[0];
  assign s = next;
endmodule
