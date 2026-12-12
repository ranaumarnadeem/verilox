// @test: parse
// @desc: logic, reg, bit and var declarations with initializers
// @lrm: 6.8
module m;
  logic [3:0] a = 4'h1;
  reg         r;
  bit   [7:0] b = '1, c;
  var         v;
  var logic [1:0] vl = 2'b10;
  static logic s;
endmodule
