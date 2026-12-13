// @test: elab
// @desc: overriding localparam D is an error; u_ok and the rest of u_bad still elaborate
// @lrm: 6.20.4
// @top: top
// @expect: error
// @diag: E-PARAM-LOCAL
module leaf #(parameter int W = 4) (output logic [W-1:0] y);
  localparam int D = W * 2;
  assign y = '1;
endmodule

module top (output logic [7:0] y0, output logic [3:0] y1);
  leaf #(.W(8))        u_ok  (.y(y0));
  leaf #(.W(4), .D(3)) u_bad (.y(y1));
endmodule
