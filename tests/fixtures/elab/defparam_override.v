// @test: elab
// @desc: defparam sets u0.W to 8 with a warning; u1 keeps the default W = 4
// @lrm: 23.10.1
// @top: top
// @expect: warning
// @diag: W-DEFPARAM
module leaf #(parameter W = 4) (output [W-1:0] y);
  assign y = {W{1'b1}};
endmodule

module top (output [7:0] y0, output [3:0] y1);
  leaf u0 (.y(y0));
  leaf u1 (.y(y1));
  defparam u0.W = 8;
endmodule
