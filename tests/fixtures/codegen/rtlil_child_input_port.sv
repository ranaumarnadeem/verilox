// @test: codegen
// @desc: reading an input port of an instance below reads the signal connected to it
// @lrm: VLX-RTLIL, 23.6
// @top: top
module leaf (input logic [3:0] a, output logic [3:0] y);
  assign y = ~a;
endmodule

module mid (input logic [3:0] b, output logic [3:0] y);
  leaf l (.a(b), .y(y));
endmodule

module top (input logic [3:0] a, c, output logic [3:0] y, z, w);
  mid m (.b(c), .y(y));
  leaf u (.a(a), .y());
  assign z = m.l.a ^ u.a;
  assign w = m.b;
endmodule
