// @test: elab
// @desc: 4-bit a on an 8-bit input is zero-extended and 8-bit y on a 4-bit net is truncated; both warn
// @lrm: 23.3.2, VLX-LINT
// @top: top
// @expect: warning
// @diag: W-PORT-WIDTH
module leaf (input logic [7:0] a, output logic [7:0] y);
  assign y = ~a;
endmodule

module top (input logic [3:0] a, output logic [3:0] y, output logic [7:0] y_ok);
  leaf u_bad (.a(a), .y(y));
  leaf u_ok  (.a({4'h0, a}), .y(y_ok));
endmodule
