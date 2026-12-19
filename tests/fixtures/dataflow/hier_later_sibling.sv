// @test: dataflow
// @desc: a hierarchical name may reach an instance declared later, beside or above the reader
// @lrm: VLX-DATAFLOW, 23.6, 23.8
// @top: top
module reader (output logic [3:0] y);
  assign y = top.u2.v + top.k;
endmodule

module holder (input logic [3:0] a);
  logic [3:0] v;
  assign v = ~a;
endmodule

module mid (output logic [3:0] y);
  reader r (.y(y));
endmodule

module top (input logic [3:0] a, k, output logic [3:0] y, z);
  reader u1 (.y(y));
  mid m (.y(z));
  holder u2 (.a(a));
endmodule
