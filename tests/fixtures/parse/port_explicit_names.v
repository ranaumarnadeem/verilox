// @test: parse
// @desc: non-ANSI header with explicit port expressions .name(expr)
// @lrm: 23.2.2.1
module m (.lo(bus[3:0]), .hi(bus[7:4]), .bit0(flag));
  input [7:0] bus;
  input flag;
endmodule
