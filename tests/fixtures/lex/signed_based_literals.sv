// @test: lex
// @desc: signed based literals with s and S for every base
// @lrm: 5.7.1
module m;
  localparam logic signed [7:0]  A = 8'sb1010_1010;
  localparam logic signed [7:0]  B = 8'SHff;
  localparam logic signed [11:0] C = 12'so777;
  localparam logic signed [31:0] D = 32'sd5;
endmodule
