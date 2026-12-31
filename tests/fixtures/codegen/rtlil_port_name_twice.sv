// @test: codegen
// @desc: rtlil names the second of two ports with one name by its position
// @lrm: VLX-RTLIL, 23.2.2.1
// @top: top
module leaf (b, .b(c), y, y);
  input b, c;
  output y;
  assign y = b & ~c;
endmodule
module top (input p, q, output y, z, n);
  leaf u (p, q, y, z);
  leaf v (.b(q), .y(n));
endmodule
