// @test: elab
// @desc: wide connections are split across array instances, leftmost index gets leftmost bits; en is shared
// @lrm: 23.3.3.5
// @top: top
module and2 (input logic a, b, output logic y);
  assign y = a & b;
endmodule

module pass2 (input logic [1:0] d, output logic [1:0] q);
  assign q = d;
endmodule

module top (
  input  logic [3:0] a, input  logic en, input  logic [5:0] d,
  output logic [3:0] y, output logic [5:0] q
);
  and2  u [3:0] (.a(a), .b(en), .y(y));  // u[3] gets a[3], u[0] gets a[0]; en goes to all four
  pass2 p [0:2] (.d(d), .q(q));          // ascending: p[0] gets d[5:4], p[2] gets d[1:0]
endmodule
