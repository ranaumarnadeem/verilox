// @test: parse
// @desc: parameters and localparams declared in the module body
// @lrm: 6.20.2, 6.20.4
module m (y);
  parameter [3:0] P = 4'd1, Q = 4'd2;
  parameter integer N = 3;
  localparam L = P + Q;
  output [L-1:0] y;
  assign y = 0;
endmodule
