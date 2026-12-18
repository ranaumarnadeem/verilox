// @test: codegen
// @desc: elaborated output keeps the default of a port and the value of a supply net
// @lrm: VLX-EMIT, 23.2.2.4, 6.7
// @top: top
module leaf (input logic [3:0] i, input logic [3:0] j = 4'h5, output logic [3:0] o);
  assign o = i + j;
endmodule
module top (input logic [3:0] a, output logic [3:0] y);
  supply1 vdd;
  leaf u (.i({a[3:1], vdd}), .o(y));
endmodule
