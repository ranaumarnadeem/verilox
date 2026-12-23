// @test: dataflow
// @desc: a gated and a muxed clock are the expression in the event control, whatever the order of declaration
// @lrm: VLX-DATAFLOW, 9.4.2
// @top: top
module top (
  input  logic en, clk, clk2, sel, d,
  output logic gated, muxed
);
  always_ff @(posedge (clk & en)) gated <= d;
  always_ff @(posedge (sel ? clk : clk2)) muxed <= d;
endmodule
