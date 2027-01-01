// @test: preprocess
// @desc: an argument names a macro, `` next to a blank joins nothing, and a joined name can be the one of a macro
// @lrm: 22.5.1
`define WIDTH_A 4
`define BITS_A 8
`define WIDTH(unit) `WIDTH_``unit
`define VALUE(name) `name
`define NAMED(name) `name``_A
`define AFTER(name) ```name``_A
`define APART(a, b) a `` b
`define OPEN(a) x``a``y
module m;
  logic [`WIDTH(A)-1:0] a;
  logic [`VALUE(WIDTH_A)-1:0] b;
  logic [`NAMED(BITS)-1:0] c;
  logic [`AFTER(BITS)-1:0] d;
  `APART(logic, e);
  logic `OPEN(), `OPEN(_);
endmodule
