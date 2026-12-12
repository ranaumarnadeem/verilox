// @test: dataflow
// @desc: y has two drivers on disjoint bit ranges; this is not a multiple-driver conflict
// @lrm: VLX-DATAFLOW
// @top: top
module top (input logic [3:0] a, b, output logic [7:0] y);
  assign y[3:0] = a;
  assign y[7:4] = b;
endmodule
