// @test: dataflow
// @desc: an input port left out of the connections has its default
// @lrm: VLX-DATAFLOW, 23.2.2.4
// @top: top
module leaf (input logic [3:0] i, input logic [3:0] j = 4'h5, output logic [3:0] o);
  assign o = i + j;
endmodule
module top (input logic [3:0] a, b, output logic [3:0] y, z);
  leaf u (.i(a), .o(y));
  leaf v (.i(a), .j(b), .o(z));
endmodule
