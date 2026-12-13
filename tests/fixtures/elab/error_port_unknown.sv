// @test: elab
// @desc: connecting .en, which leaf does not have, is an error; u_ok and u_bad's other ports still bind
// @lrm: 23.3.2.2
// @top: top
// @expect: error
// @diag: E-PORT-UNKNOWN
module leaf (input logic a, output logic y);
  assign y = ~a;
endmodule

module top (input logic a, output logic y0, y1);
  leaf u_ok  (.a(a), .y(y0));
  leaf u_bad (.a(a), .y(y1), .en(1'b1));
endmodule
