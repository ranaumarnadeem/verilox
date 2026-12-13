// @test: elab
// @desc: a two-dimensional instance array has one instance per index pair, named u[i][j]
// @lrm: 23.3.3
// @top: top
module leaf #(parameter int W = 2) (input logic [W-1:0] i, output logic [W-1:0] o);
  assign o = i;
endmodule

module top (input logic [11:0] a, output logic [11:0] y);
  leaf u [0:1][2:0] (.i(a), .o(y));
endmodule
