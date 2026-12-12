// @test: elab
// @desc: assigning 16 bits to 8 bits warns and names both widths
// @lrm: VLX-LINT, 11.6
// @top: top
// @expect: warning
// @diag: W-WIDTH-TRUNC
module top (input logic [15:0] a, output logic [7:0] y);
  assign y = a;
endmodule
