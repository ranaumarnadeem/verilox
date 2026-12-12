// @test: elab
// @desc: one unsigned operand makes the compare unsigned; $signed restores it; sign extension
// @lrm: 11.7, 11.8.1
// @top: top
module top (
  input  logic signed [7:0]  s,
  input  logic        [7:0]  u,
  output logic               lt_mixed, lt_signed,
  output logic signed [15:0] ext
);
  assign lt_mixed  = s < u;
  assign lt_signed = s < $signed(u);
  assign ext       = s;
endmodule
