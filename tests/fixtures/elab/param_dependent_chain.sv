// @test: elab
// @desc: B = A * 2 and C = B + 1 are recomputed from the overridden value, not the default
// @lrm: 6.20.2
// @top: top
module leaf #(parameter int A = 2, parameter int B = A * 2, localparam int C = B + 1)
             (output logic [C-1:0] y);
  assign y = '1;
endmodule

module top (output logic [4:0] y0, output logic [10:0] y1, output logic [3:0] y2);
  leaf                u_default (.y(y0));  // A=2, B=4,  C=5
  leaf #(.A(5))       u_a       (.y(y1));  // A=5, B=10, C=11
  leaf #(.A(5), .B(3)) u_ab     (.y(y2));  // A=5, B=3,  C=4
endmodule
