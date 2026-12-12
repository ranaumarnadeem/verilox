// @test: parse
// @desc: typed parameters, a type parameter and a localparam using them
// @lrm: 6.20.2, 6.20.3, 6.20.4
module m #(
  parameter int unsigned WIDTH = 8,
  parameter logic [3:0]  MODE  = 4'h2,
  parameter type         T     = logic [WIDTH-1:0]
) ();
  localparam int DEPTH = 2 ** WIDTH;
  T data;
endmodule
