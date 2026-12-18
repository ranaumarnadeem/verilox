// @test: codegen
// @desc: initial values of variables become init rules, a constant where nothing else drives it, and memory contents
// @lrm: VLX-RTLIL, 6.8
// @top: top
module top (input logic clk, we, input logic [1:0] at, input logic [3:0] d, output logic [3:0] y, z, r, output reg w = 1'b1);
  logic [3:0] k = 4'h5;
  logic [3:0] q = 4'h9;
  logic [3:0] m [4] = '{4'h1, 4'h2, 4'h3, 4'h4};
  always_ff @(posedge clk) begin
    q <= q + d;
    w <= ~w;
    if (we) m[at] <= d;
  end
  assign y = d ^ k;
  assign z = q;
  assign r = m[at];
endmodule
