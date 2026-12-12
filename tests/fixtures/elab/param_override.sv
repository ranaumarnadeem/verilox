// @test: elab
// @desc: default, named and positional overrides; dependent parameter D recomputed per instance
// @lrm: 23.10.2, 6.20.2
// @top: top
module leaf #(parameter int W = 4, parameter int D = W * 2) (output logic [D-1:0] y);
  assign y = '1;
endmodule

module top (output logic [15:0] y0, output logic [7:0] y1, output logic [9:0] y2);
  leaf          u_default (.y(y1));  // W=4, D=8
  leaf #(.W(8)) u_named   (.y(y0));  // W=8, D=16
  leaf #(5, 10) u_pos     (.y(y2));  // W=5, D=10
endmodule
