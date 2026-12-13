// @test: elab
// @desc: ?: sizes both result operands to the larger one; the condition itself is self-determined
// @lrm: 11.6.1, 11.4.11
// @top: top
module top (input logic c, input logic [3:0] a, input logic [7:0] b, output logic [7:0] y);
  localparam logic [3:0] F = 4'hF, ONE = 4'h1;
  localparam logic [7:0] SEL_T = 1'b1 ? F + ONE : 8'h00;    // 8'h10: F + ONE evaluated at 8 bits
  localparam logic [7:0] SEL_C = (F + ONE) ? 8'hAA : 8'h55; // 8'h55: the condition wraps to 0 at 4 bits
  localparam int         SEL_W = $bits(1'b1 ? 4'h0 : 6'h0); // 6
  assign y = c ? a : b;
endmodule
