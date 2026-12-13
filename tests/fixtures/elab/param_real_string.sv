// @test: elab
// @desc: real SCALE sets W = SCALE * 4 (6, then 10 after override); string NAME is overridden
// @lrm: 6.20.2
// @top: top
module leaf #(
  parameter real   SCALE = 1.5,
  parameter string NAME  = "leaf",
  localparam int   W     = $rtoi(SCALE * 4)
) (output logic [W-1:0] y);
  assign y = '1;
endmodule

module top (output logic [5:0] y0, output logic [9:0] y1);
  leaf                               u_def  (.y(y0));  // SCALE 1.5, W 6
  leaf #(.SCALE(2.5), .NAME("fast")) u_fast (.y(y1));  // SCALE 2.5, W 10
endmodule
