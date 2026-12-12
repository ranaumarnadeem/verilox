// @test: parse
// @desc: precedence and associativity: arithmetic, shifts, bitwise, logical, nested ?:, **
// @lrm: 11.3.2
module m (
  input  logic [7:0] a, b, c,
  input  logic       s,
  output logic [7:0] y0, y1, y2, y4, y5,
  output logic       y3
);
  assign y0 = a + b * c;
  assign y1 = a << 2 | b & c;
  assign y2 = s ? a : s ? b : c;
  assign y3 = !a[0] || b[1] && ~^c;
  assign y4 = 2 ** 3 ** 2;
  assign y5 = {2{a[3:0]}} ^ -b;
endmodule
