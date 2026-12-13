// @test: dataflow
// @desc: a connection as wide as a two-dimensional instance array is split with the leftmost dimension outermost and each dimension from its left bound, so u[0][2] gets the leftmost bits; u[1][0].o reaches one instance
// @lrm: VLX-DATAFLOW, 23.3.3.5
// @top: top
module leaf (input logic [1:0] i, output logic [1:0] o);
  assign o = i;
endmodule

module top (input logic [11:0] a, output logic [11:0] y, output logic [1:0] z);
  leaf u [0:1][2:0] (.i(a), .o(y));
  assign z = u[1][0].o;
endmodule
