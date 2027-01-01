// @test: dataflow
// @desc: a wildcard connection leaves an empty place of an old-style header open
// @lrm: VLX-DATAFLOW, 23.3.2.4, 23.2.2.1
// @top: top
module leaf (a, , b);
  input a;
  output b;
  assign b = a;
endmodule
module top (input wire a, output wire b);
  leaf u (.*);
endmodule
