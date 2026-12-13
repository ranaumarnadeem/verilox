// @test: codegen
// @desc: leaf used twice with W=4 and once with W=8 is emitted as two modules, one per specialization
// @lrm: VLX-EMIT, 23.10
// @top: top
module leaf #(parameter int W = 4) (input logic [W-1:0] a, output logic [W-1:0] y);
  assign y = ~a;
endmodule

module top (input  logic [3:0] a4, input  logic [7:0] a8,
            output logic [3:0] y4_first, y4_second, output logic [7:0] y8);
  leaf          u_w4_first  (.a(a4), .y(y4_first));
  leaf #(.W(4)) u_w4_second (.a(a4), .y(y4_second));
  leaf #(.W(8)) u_w8        (.a(a8), .y(y8));
endmodule
