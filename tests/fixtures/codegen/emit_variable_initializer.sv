// @test: codegen
// @desc: elaborated output gives variable initializers as initial assignments
// @lrm: VLX-EMIT, 6.8
// @top: top
module top (input logic clk, input logic [3:0] a, output logic [3:0] y, output reg w = 1'b1);
  logic [3:0] q = 4'h9;
  always_ff @(posedge clk) begin
    q <= q + a;
    w <= ~w;
  end
  assign y = q;
endmodule
