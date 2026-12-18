// @test: codegen
// @desc: an initial block under a constant comparison of parameters is folded, so its value stays a constant
// @lrm: VLX-RTLIL, 6.8, 11.6.1
// @top: top
module top #(parameter S = "MINI", parameter [7:0] P = 8'h5) (input logic clk, input logic [7:0] d, output reg [7:0] q, r);
  initial if (S == "NONE") q = P;
  initial if (S != "NONE" && P > 8'h1) r = P;
  always @(posedge clk) begin
    q <= d;
    r <= ~d;
  end
endmodule
