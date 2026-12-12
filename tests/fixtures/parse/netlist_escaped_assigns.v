// @test: parse
// @desc: assigns and selects on escaped bus and hierarchical-looking names
// @lrm: VLX-NETLIST, 5.6.1
module top (a, y);
  input [3:0] a;
  output [3:0] y;
  wire [3:0] \core.bus ;
  wire \core.flag ;
  assign \core.bus = a;
  assign \core.flag = \core.bus [0];
  assign y = { \core.bus [3:1], \core.flag };
endmodule
