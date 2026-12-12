// @test: lex
// @desc: real literals with exponents, signs and underscores
// @lrm: 5.7.2
module m;
  localparam real A = 1.0e-3;
  localparam real B = 2E10;
  localparam real C = 1_000.5;
  localparam real D = 6.02e+23;
  localparam real E = 1e5;
  localparam real F = 0.5;
endmodule
