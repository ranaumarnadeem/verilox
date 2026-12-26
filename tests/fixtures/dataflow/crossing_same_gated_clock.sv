// @test: dataflow
// @desc: a gated clock given as the same as another one joins the clock it gates, also through a latch and a multiplexer
// @lrm: VLX-DATAFLOW, 9.4.2
// @top: top
// @same: top.gated, top.clk_b
// @same: top.latched, top.clk_d
// @same: top.chosen, top.clk_g
module top (input logic clk_a, clk_b, clk_c, clk_d, clk_e, clk_f, clk_g, en, sel, d,
            output logic a, a_gated, b, c, e, f, g);
  logic gated, latched, chosen, open;
  assign gated = clk_a & en;
  always_latch if (!clk_c) open = en;
  assign latched = clk_c & open;
  assign chosen = sel ? clk_e : clk_f;
  always_ff @(posedge clk_a) a <= d;
  always_ff @(posedge gated) a_gated <= d;
  always_ff @(posedge clk_b) b <= a ^ a_gated;
  always_ff @(posedge latched) c <= b;
  always_ff @(posedge clk_d) e <= c;
  always_ff @(posedge chosen) f <= e;
  always_ff @(posedge clk_g) g <= f;
endmodule
