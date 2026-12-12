// @test: lex
// @desc: identifiers may start with _ and contain $; a and A are different names
// @lrm: 5.6
module m;
  logic _x;
  logic a$b;
  logic a;
  logic A;
  logic __double__;
endmodule
