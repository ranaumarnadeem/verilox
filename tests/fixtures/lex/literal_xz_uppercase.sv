// @test: lex
// @desc: upper-case base letters and X/Z digits
// @lrm: 5.7.1
module m;
  localparam logic [7:0] A = 8'HXZ;
  localparam logic [3:0] B = 4'B10ZX;
  localparam logic [8:0] C = 9'O7_7_7;
  localparam int         D = 'D9;
endmodule
