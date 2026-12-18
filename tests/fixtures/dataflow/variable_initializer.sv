// @test: dataflow
// @desc: a variable declared with a value gets it once, at the start; one nothing else drives keeps it
// @lrm: VLX-DATAFLOW, 6.8
// @top: top
module top (input logic clk, input logic [3:0] a, output logic [3:0] y, output logic [3:0] z, output reg w = 1'b1);
  logic [3:0] k = 4'h5;
  logic [3:0] q = 4'h9;
  always_ff @(posedge clk) begin
    q <= q + a;
    w <= ~w;
  end
  assign y = a ^ k;
  assign z = q;
endmodule
