// @test: elab
// @desc: 8'd300 does not fit in 8 bits: warns and keeps the low bits, 300 - 256 = 44 (8'h2C)
// @lrm: 5.7.1, VLX-LINT
// @top: top
// @expect: warning
// @diag: W-LITERAL-TRUNC
module top (output logic [7:0] y, z);
  localparam logic [7:0] P = 8'd300;
  localparam logic [7:0] Q = 8'd255;
  assign y = P;
  assign z = Q;
endmodule
