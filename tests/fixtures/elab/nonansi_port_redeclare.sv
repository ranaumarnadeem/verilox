// @test: elab
// @desc: a non-ANSI port declaration completed by one net or variable declaration, before or after it, is not a redeclaration
// @lrm: 23.2.2
// @top: top
module top (a, b, q, r);
  input a;
  wire [3:0] b;
  input [3:0] b;
  output q;
  reg q;
  output [3:0] r;
  logic [3:0] r;
  always @* q = a;
  assign r = b;
endmodule
