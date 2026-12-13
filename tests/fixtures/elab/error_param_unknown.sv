// @test: elab
// @desc: overriding DEPTH, which leaf does not declare, is an error; u_ok and u_bad's W still apply
// @lrm: 23.10.2
// @top: top
// @expect: error
// @diag: E-PARAM-UNKNOWN
module leaf #(parameter int W = 4) (output logic [W-1:0] y);
  assign y = '1;
endmodule

module top (output logic [7:0] y0, output logic [5:0] y1);
  leaf #(.W(8))            u_ok  (.y(y0));
  leaf #(.W(6), .DEPTH(2)) u_bad (.y(y1));
endmodule
