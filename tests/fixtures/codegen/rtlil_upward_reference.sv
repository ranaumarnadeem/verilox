// @test: codegen
// @desc: references up and across the hierarchy become ports named by the signal's path
// @lrm: VLX-RTLIL, 23.6, 23.8
// @top: top
module reader (input logic [3:0] a, output logic [3:0] y);
  assign y = a ^ top.k ^ top.u2.v;
  assign top.w = a[0];
  assign u2.d = a[1];
endmodule

module holder (input logic [3:0] a);
  logic [3:0] v;
  logic d;
  assign v = a + {3'b0, d};
endmodule

module top (input logic [3:0] a, k, output logic [3:0] y, output logic w);
  reader u1 (.a(a), .y(y));
  holder u2 (.a(k));
endmodule
