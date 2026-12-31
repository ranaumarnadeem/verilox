// @test: elab
// @desc: the name of a port that stands for an expression is not declared in the module
// @lrm: 23.2.2.1, 23.6
// @top: top
// @expect: error
// @diag: E-UNDECLARED
module leaf (.p({a, c}), y);
  input a, c;
  output y;
  assign y = p[0];
endmodule
module top (input [1:0] i, output y, output [1:0] z);
  leaf u (.p(i), .y(y));
  assign z = u.p;
endmodule
