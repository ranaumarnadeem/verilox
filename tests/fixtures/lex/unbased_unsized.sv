// @test: lex
// @desc: unbased unsized literals '0 '1 'x 'z
// @lrm: 5.7.1
module m (output logic [31:0] a, b, c, d);
  assign a = '0;
  assign b = '1;
  assign c = 'x;
  assign d = 'z;
endmodule
