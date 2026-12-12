// @test: parse
// @desc: generic interface port, modport-qualified port, interface with ports
// @lrm: 25.3, 25.5
interface ctl_if (input logic clk);
  logic go;
  modport mst (output go, input clk);
  modport slv (input go, clk);
endinterface

module mst_m (ctl_if.mst c);
  assign c.go = 1'b1;
endmodule

module any_m (interface c);
endmodule

module top (input logic clk);
  ctl_if c (clk);
  mst_m u0 (.c(c));
  any_m u1 (.c(c.slv));
endmodule
