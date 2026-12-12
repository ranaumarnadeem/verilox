// @test: parse
// @desc: multi-dimensional packed and unpacked arrays and ranges in both orders
// @lrm: 7.4
module m;
  logic [3:0][7:0]  pk;
  logic [7:0]       mem [0:255];
  logic [7:0]       grid [2][4];
  logic [0:3]       rev;
  logic [1:0][3:0]  cube [3][2:0];
endmodule
