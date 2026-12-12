// @test: elab
// @desc: four instances but only two specializations of leaf (W=8 and W=4)
// @lrm: VLX-ELAB
// @top: top
module leaf #(parameter int W = 1) (input logic [W-1:0] a, output logic [W-1:0] y);
  assign y = a;
endmodule

module top (input logic [7:0] a, output logic [7:0] y0, y1, y2, output logic [3:0] y3);
  leaf #(8)     u0 (a, y0);
  leaf #(8)     u1 (a, y1);
  leaf #(.W(8)) u2 (.a(a), .y(y2));
  leaf #(4)     u3 (a[3:0], y3);
endmodule
