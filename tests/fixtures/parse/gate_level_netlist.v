// @test: parse
// @desc: Yosys-style gate-level netlist: standard cells, escaped hierarchical net names
// @lrm: VLX-NETLIST, 5.6.1
module top (clk, a, b, y);
  input clk;
  input a;
  input b;
  output y;
  wire _0_;
  wire \u_core.n1 ;
  sky130_fd_sc_hd__nand2_1 _1_ (.A(a), .B(b), .Y(_0_));
  sky130_fd_sc_hd__inv_1   _2_ (.A(_0_), .Y(\u_core.n1 ));
  sky130_fd_sc_hd__dfxtp_1 _3_ (.CLK(clk), .D(\u_core.n1 ), .Q(y));
endmodule
