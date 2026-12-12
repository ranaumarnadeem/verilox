// @test: elab
// @desc: undefined standard cells become black boxes; hierarchy has three cell instances
// @lrm: VLX-NETLIST
// @top: top
// @blackbox
// @diag: N-BLACKBOX
module top (clk, a, b, y);
  input clk;
  input a;
  input b;
  output y;
  wire _0_;
  wire _1_;
  sky130_fd_sc_hd__nand2_1 _2_ (.A(a), .B(b), .Y(_0_));
  sky130_fd_sc_hd__inv_1   _3_ (.A(_0_), .Y(_1_));
  sky130_fd_sc_hd__dfxtp_1 _4_ (.CLK(clk), .D(_1_), .Q(y));
endmodule
