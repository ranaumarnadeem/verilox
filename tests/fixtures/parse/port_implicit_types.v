// @test: parse
// @desc: implicit net ports and explicit reg, signed and var ports
// @lrm: 23.2.2.2, 6.7
module m (
  input              a,
  input  signed [7:0] s,
  output reg   [3:0] q,
  output var logic   v,
  inout  tri         t
);
endmodule
