// @test: codegen
// @desc: the drivers of a wor or wand net are combined with or and and, bit by bit where they drive parts
// @lrm: VLX-RTLIL, 6.6.3
// @top: top
module top (input logic [3:0] a, b, input logic c, output wand [3:0] y, output wor [1:0] z, w);
  assign y = a;
  assign y = b;
  assign y[0] = c;
  assign z = a[1:0];
  assign z = b[3:2];
  assign w = a[3:2];
endmodule
