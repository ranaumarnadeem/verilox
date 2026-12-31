// @test: codegen
// @desc: arrays of cells that are not defined, connected to more than one bit and to one that all elements share
// @lrm: VLX-NETLIST, 23.3.3.5
// @top: top
// @blackbox
// @diag: N-BLACKBOX
module top (input clk, input [3:0] a, output [3:0] y, output [1:0] q);
  INV_X1 inverters [3:0] (.A(a), .Y(y));
  DFF #(.INIT(1)) flops [0:1] (.CK(clk), .D(a[2:1]), .Q(q));
  FILL spare [1:0] ();
endmodule
