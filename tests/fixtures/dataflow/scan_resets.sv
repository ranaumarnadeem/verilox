// @test: dataflow
// @desc: resets that a scan test cannot control: made by a latch, a second one made by a register, and one that always holds behind an inverter; the inverse of 1 never does
// @lrm: VLX-DATAFLOW, 9.4.2.2
// @top: top
// @expect: ok
// @scan: top.with_set
module top (
  input logic clk, rst_n, en, d,
  output logic from_latch, with_set, always_reset, never_reset
);
  logic held, set;
  wire zero = 1'b0, one = 1'b1;
  wire on = ~zero, off = ~one;
  always_latch if (en) held = rst_n;
  always_ff @(posedge clk) set <= d;
  always_ff @(posedge clk or negedge held)
    if (!held) from_latch <= 1'b0; else from_latch <= d;
  always_ff @(posedge clk or negedge rst_n or posedge set)
    if (!rst_n) with_set <= 1'b0; else if (set) with_set <= 1'b1; else with_set <= d;
  always_ff @(posedge clk or posedge on)
    if (on) always_reset <= 1'b0; else always_reset <= d;
  always_ff @(posedge clk or posedge off)
    if (off) never_reset <= 1'b0; else never_reset <= d;
endmodule
