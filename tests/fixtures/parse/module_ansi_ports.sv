// @test: parse
// @desc: ANSI header with a parameter port list and all port directions
// @lrm: 23.2.2.2
module m #(parameter int W = 8) (
  input  logic         clk,
  input  logic         rst_n,
  input  logic [W-1:0] d,
  output logic [W-1:0] q,
  inout  wire          pad
);
endmodule
