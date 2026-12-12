// @test: dataflow
// @desc: drivers and loads through an internal wire; t has two loads
// @lrm: VLX-DATAFLOW, 10.3
// @top: top
module top (input logic a, b, c, output logic y, z);
  logic t;
  assign t = a & b;
  assign y = t | c;
  assign z = ~t;
endmodule
