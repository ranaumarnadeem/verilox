// @test: codegen
// @desc: elaborated output writes out a tagged union that has no name in reach, with its void member
// @lrm: VLX-EMIT, 7.3.2, 11.9, 6.20.3
// @top: top
module hold #(parameter type T = logic) (input logic clk, input T d, output T q);
  always_ff @(posedge clk) q <= d;
endmodule

module top (input logic clk, input logic [3:0] a, output logic [3:0] y);
  typedef union tagged packed { void none; logic [3:0] some; } maybe_t;
  union tagged packed { logic [3:0] lo; logic [3:0] hi; } w;
  maybe_t d, q;
  assign d = tagged some (a);
  assign w = tagged hi (a);
  hold #(.T(maybe_t)) u (.clk, .d, .q);
  assign y = q.some ^ w.hi;
endmodule
