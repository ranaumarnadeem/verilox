// @test: elab
// @desc: tagged union widths, with tag bits for the member count and none for one member, and constant tagged values with the tag above the right-justified member
// @lrm: 7.3.2, 11.9
// @top: top
typedef union tagged packed { bit [6:0] v1; bit [6:0] v2; } two_t;
typedef union tagged packed { void a; bit [3:0] b; bit [1:0] c; bit [7:0] d; bit e; } five_t;
typedef union tagged packed { bit [5:0] only; } one_t;

module top (output int y);
  localparam two_t P1 = tagged v1 (85);
  localparam two_t P2 = tagged v2 (10);
  localparam five_t Q = tagged c (2'd3);
  localparam five_t R = tagged a;
  localparam int W2 = $bits(two_t);
  localparam int W5 = $bits(five_t);
  localparam int W1 = $bits(one_t);
  assign y = int'(P1) + int'(P2) + int'(Q) + int'(R) + W2 + W5 + W1;
endmodule
