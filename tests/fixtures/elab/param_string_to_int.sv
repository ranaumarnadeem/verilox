// @test: elab
// @desc: a string literal in an integral parameter becomes its character codes: "no" is 16'h6E6F = 28271, "ab" is 24930
// @lrm: 5.9, 6.20.2
// @top: top
module top #(parameter int W = 64) (output logic [7:0] y);
  localparam int USE = W < 49 ? "yes" : "no";
  localparam logic [15:0] TWO = "ab";
  assign y = TWO[7:0];
endmodule
