// @test: elab
// @desc: a macro of the first file is defined in the library after it; buf8 is 8 bits wide
// @lrm: 3.12.1, 22.5.1
// @top: top
// @library: lib/uses_macro.v
`define BUS_WIDTH 8
module top (input [`BUS_WIDTH-1:0] a, output [`BUS_WIDTH-1:0] y);
  buf8 u (.a(a), .y(y));
endmodule
