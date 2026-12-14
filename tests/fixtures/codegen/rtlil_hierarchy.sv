// @test: codegen
// @desc: each specialization is one module and instances are cells of it
// @lrm: VLX-RTLIL, 23.3.2, 23.10
// @top: top
module adder #(parameter int W = 4) (input logic [W-1:0] a, b, output logic [W:0] y);
  assign y = a + b;
endmodule

module top (
    input  logic [3:0] a,
    input  logic [7:0] b,
    output logic [4:0] narrow,
    output logic [8:0] wide
);
  adder #(.W(4)) u_narrow (.a(a), .b(a), .y(narrow));
  adder #(.W(8)) u_wide (.a(b), .b({4'd0, a}), .y(wide));
endmodule
