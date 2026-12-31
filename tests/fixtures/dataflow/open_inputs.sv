// @test: dataflow
// @desc: an open input has its default unless it is written as .p(), else the value of tri0, tri1 or a directive
// @lrm: VLX-DATAFLOW, 23.2.2.4, 6.6.5, 22.9
// @top: top
`unconnected_drive pull1
module leaf (input logic a = 1'b0, input logic b, output logic y);
  assign y = a ^ b;
endmodule
`nounconnected_drive
module pulls (input tri0 a, b, input tri1 [1:0] c, output y, output [1:0] z);
  assign y = a | b;
  assign z = c;
endmodule
module old (a, b, y);
  input a, b;
  output y;
  tri1 a;
  tri0 b;
  assign y = a & ~b;
endmodule
module top (output [2:0] y, output [1:0] z, output [1:0] w);
  leaf u0 (.a(), .b(), .y(y[0]));
  leaf u1 (, , y[1]);
  leaf u2 (.y(y[2]));
  pulls v0 (.a(), .y(z[0]), .z(w));
  old v1 (, , z[1]);
endmodule
