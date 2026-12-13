// @test: elab
// @desc: compare operands are sized to the larger operand, not the context; the result is 1-bit unsigned
// @lrm: 11.6.1, 11.8.1
// @top: top
module top (input logic [3:0] a, input logic [4:0] b, output logic lt, output logic [7:0] eq_wide);
  localparam logic [3:0] F = 4'hF, ONE = 4'h1;
  localparam logic [7:0] EQ_MAX = (F + ONE) == 5'h10;     // 1: sum evaluated at 5 bits keeps the carry
  localparam logic [7:0] EQ_CTX = (F + ONE) == 4'h0;      // 1: the 8-bit context does not reach the sum
  localparam int         EQ_W   = $bits(F == ONE);        // 1
  localparam logic signed [7:0] GT = 4'sd3 > -4'sd2;      // 8'sd1: the unsigned result is zero-extended
  assign lt      = a < b;
  assign eq_wide = (a + 4'd1) == b;
endmodule
