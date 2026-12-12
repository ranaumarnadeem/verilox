// @test: preprocess
// @desc: empty actual arguments take the default or expand to nothing
// @lrm: 22.5.1
`define DECL(t = logic, name = x, w = ) t w name;
module m;
  `DECL(, a, )
  `DECL(bit, b, [3:0])
  `DECL(, , )
endmodule
