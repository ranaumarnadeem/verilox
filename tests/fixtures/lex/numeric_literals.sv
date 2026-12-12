// @test: lex
// @desc: sized, based, signed, underscored, x/z/? and real literals
// @lrm: 5.7.1, 5.7.2
module m;
  localparam logic [7:0]  A = 8'hFF;
  localparam logic [3:0]  B = 4'b10x1;
  localparam logic [11:0] C = 12'o7_7_7;
  localparam int          D = 32'sd42;
  localparam logic [7:0]  E = 8'b1010_1010;
  localparam int          F = 'h1F;
  localparam int          G = 1_000_000;
  localparam real         H = 1.5e3;
  localparam real         I = 3.14;
  localparam logic [3:0]  J = 4'bz01?;
endmodule
