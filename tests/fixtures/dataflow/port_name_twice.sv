// @test: dataflow
// @desc: two ports of a header with one name, connected by position
// @lrm: VLX-DATAFLOW, 23.2.2.1
// @top: top
module leaf (b, .b(c), y, y);
  input b, c;
  output y;
  assign y = b & ~c;
endmodule
module top (input p, q, output y, z);
  leaf u (p, q, y, z);
endmodule
