// @test: elab
// @desc: input en left empty in u_empty and omitted in u_missing; both get a note and float at z
// @lrm: 23.3.2, VLX-LINT
// @top: top
// @diag: N-UNCONNECTED
module leaf (input logic a, input logic en, output logic y);
  assign y = a & en;
endmodule

module top (input logic a, output logic y0, y1);
  leaf u_empty   (.a(a), .en(), .y(y0));
  leaf u_missing (.a(a), .y(y1));
endmodule
