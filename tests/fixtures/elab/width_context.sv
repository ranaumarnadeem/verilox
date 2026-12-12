// @test: elab
// @desc: context-determined widths (LRM 11.6): the 9-bit context keeps the carry before the shift
// @lrm: 11.6
// @top: top
module top (
  input  logic [7:0] a, b,
  output logic [8:0] sum,
  output logic [7:0] trunc_sum,
  output logic [8:0] half
);
  assign sum       = a + b;         // evaluated at 9 bits
  assign half      = (a + b) >> 1;  // evaluated at 9 bits, carry shifts into bit 7
  assign trunc_sum = sum[7:0];
endmodule
