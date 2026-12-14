// @test: codegen
// @desc: a read of a signal two levels down becomes output ports along the path
// @lrm: VLX-RTLIL, 23.6
// @top: top
module leaf (input logic a, output logic y);
  logic inner;
  assign inner = ~a;
  assign y = inner;
endmodule

module mid (input logic a, output logic y);
  leaf l (.a(a), .y(y));
endmodule

module top (input logic a, output logic y, output logic peek);
  mid m (.a(a), .y(y));
  assign peek = m.l.inner;
endmodule
