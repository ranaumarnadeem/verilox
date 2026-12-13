// @test: elab
// @desc: case generate keeps one branch per instance: MODE 0 g_and, MODE 2 g_or, MODE 7 default g_xor
// @lrm: 27.5
// @top: top
module alu #(parameter int MODE = 0) (input logic [3:0] a, b, output logic [3:0] y);
  case (MODE)
    0:       begin : g_and assign y = a & b; end
    1, 2:    begin : g_or  assign y = a | b; end
    default: begin : g_xor
      logic [3:0] t;
      assign t = a ^ b;
      assign y = t;
    end
  endcase
endmodule

module top (input logic [3:0] a, b, output logic [3:0] y0, y2, y7);
  alu #(.MODE(0)) u0 (.a(a), .b(b), .y(y0));
  alu #(.MODE(2)) u2 (.a(a), .b(b), .y(y2));
  alu #(.MODE(7)) u7 (.a(a), .b(b), .y(y7));
endmodule
