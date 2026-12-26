// @test: dataflow
// @desc: clocks given as the same make one domain, also with what they are gated or divided into and joined by a second group; others still cross
// @lrm: VLX-DATAFLOW, 9.4.2
// @top: top
// @expect: ok
// @same: top.clk, top.clk_on
// @same: top.u_core.clk, top.clk_debug
module core (input logic clk, clk_on, d, output logic q, awake);
  always_ff @(posedge clk) q <= d;
  always_ff @(posedge clk_on) awake <= q;
endmodule
module top (input logic clk, clk_on, clk_debug, clk_bus, d, output logic half, a, b, c, e);
  logic q, awake;
  core u_core (.clk, .clk_on, .d, .q, .awake);
  always_ff @(posedge clk_on) half <= ~half;
  always_ff @(posedge half) a <= q;
  always_ff @(posedge clk_debug) b <= awake;
  always_ff @(posedge clk_bus) c <= awake;
  always_ff @(posedge clk) e <= c;
endmodule
