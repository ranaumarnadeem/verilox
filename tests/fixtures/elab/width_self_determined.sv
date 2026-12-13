// @test: elab
// @desc: a + b inside {} is self-determined at 8 bits, so the carry kept by the 9-bit context is lost
// @lrm: 11.6.1
// @top: top
module top (input logic [7:0] a, b, output logic [8:0] sum_ctx, sum_cat);
  localparam logic [7:0] A = 8'hFF, B = 8'h01;
  localparam logic [8:0] CTX = A + B;    // 9'h100: operands extended to the 9-bit context
  localparam logic [8:0] CAT = {A + B};  // 9'h000: concatenation operand stays 8 bits
  assign sum_ctx = a + b;
  assign sum_cat = {a + b};
endmodule
