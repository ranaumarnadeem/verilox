// @test: codegen
// @desc: a hierarchical reference up the hierarchy has no RTLIL form and is reported
// @lrm: VLX-RTLIL, 23.6
// @top: top
// @expect: error
// @diag: E-RTLIL-UNSUPPORTED
module leaf (input logic a, output logic y);
  assign y = a ^ top.mode;
endmodule

module top (input logic a, input logic mode, output logic y);
  leaf u (.a(a), .y(y));
endmodule
