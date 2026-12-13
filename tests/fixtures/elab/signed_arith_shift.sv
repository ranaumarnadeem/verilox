// @test: elab
// @desc: >>> fills with the sign bit only when the expression is signed; one unsigned operand makes it logical
// @lrm: 11.4.10, 11.7
// @top: top
module top (
  input  logic signed [7:0] s,
  input  logic        [7:0] u,
  output logic        [7:0] ys, yu
);
  localparam logic signed [7:0] S = -8'sd16;     // 8'hF0
  localparam logic        [7:0] U = 8'hF0;
  localparam logic [7:0]  SA   = S >>> 2;              // 8'hFC: sign bit fills
  localparam logic [7:0]  UA   = U >>> 2;              // 8'h3C: unsigned operand, zero fill
  localparam logic [7:0]  SL   = S >> 2;               // 8'h3C: >> never fills with the sign
  localparam logic [11:0] WIDE = S >>> 2;              // 12'hFFC: S sign-extended to 12 bits first
  localparam logic [11:0] MIX  = (S >>> 2) + 12'h000;  // 12'h03C: unsigned sum, S zero-extended
  assign ys = s >>> 2;
  assign yu = u >>> 2;
endmodule
