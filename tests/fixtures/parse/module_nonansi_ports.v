// @test: parse
// @desc: Verilog-2001 non-ANSI ports with separate direction and reg declarations
// @lrm: 23.2.2.1
module m (clk, d, q);
  input clk;
  input [7:0] d;
  output [7:0] q;
  reg [7:0] q;
  always @(posedge clk) q <= d;
endmodule
