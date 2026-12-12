// @test: parse
// @desc: nested conditional operator associates to the right
// @lrm: 11.4.11
module m (input logic [1:0] s, input logic [3:0] a, b, c, d, output logic [3:0] y);
  assign y = s == 0 ? a : s == 1 ? b : s == 2 ? c : d;
endmodule
