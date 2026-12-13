// @test: dataflow
// @desc: fan-in cone of y goes through black-box cells g_inv and g_nand to a and b, not c
// @lrm: VLX-DATAFLOW, VLX-NETLIST
// @top: top
// @blackbox
module top (a, b, c, y, z);
  input a;
  input b;
  input c;
  output y;
  output z;
  wire n_nand;
  sky130_fd_sc_hd__nand2_1 g_nand  (.A(a), .B(b), .Y(n_nand));
  sky130_fd_sc_hd__inv_1   g_inv   (.A(n_nand), .Y(y));
  sky130_fd_sc_hd__inv_1   g_other (.A(c), .Y(z));
endmodule
