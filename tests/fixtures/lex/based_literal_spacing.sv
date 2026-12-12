// @test: lex
// @desc: white space is allowed between size, base and digits of a based literal
// @lrm: 5.7.1
module m;
  localparam logic [7:0]  A = 8 'h FF;
  localparam logic [3:0]  B = 4'b 1010;
  localparam logic [15:0] C = 16 'd 255;
endmodule
