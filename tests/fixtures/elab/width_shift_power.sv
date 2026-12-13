// @test: elab
// @desc: shift amount and exponent are self-determined: S + S wraps to 0 at 2 bits, and does not widen
// @lrm: 11.6.1
// @top: top
module top (input logic [7:0] a, input logic [1:0] s, output logic [7:0] y_shl, y_pow);
  localparam logic [1:0] S = 2'd2;
  localparam logic [7:0] SHL = 8'd1 << (S + S);  // 1, not 16: the amount is 2'd0
  localparam logic [7:0] POW = 8'd2 ** (S + S);  // 1, not 16: the exponent is 2'd0
  localparam int SHL_W = $bits(4'd1 << 8'd3);    // 4: the amount does not widen the result
  localparam int POW_W = $bits(4'd2 ** 8'd3);    // 4: neither does the exponent
  assign y_shl = a << (s + s);
  assign y_pow = a ** (s + s);
endmodule
