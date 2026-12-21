// @test: codegen
// @desc: an input port two or three levels down that is connected to an expression is read through output ports on the way up
// @lrm: VLX-RTLIL, 23.6
// @top: top
module leaf (input logic [3:0] x, output logic [3:0] y);
  assign y = ~x;
endmodule
module mid (input logic [3:0] a, b, output logic [3:0] y);
  leaf u2 (.x(a & b), .y(y));
endmodule
module wrap (input logic [3:0] a, b, output logic [3:0] y);
  mid u3 (.a(a ^ b), .b(b), .y(y));
endmodule
module top (input logic [3:0] a, b, output logic [3:0] y, y2, z, w, v);
  mid u1 (.a(a), .b(b), .y(y));
  wrap u4 (.a(a), .b(b), .y(y2));
  assign z = u1.u2.x;
  assign w = u4.u3.u2.x;
  assign v = u4.u3.a;
endmodule
