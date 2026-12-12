// @test: parse
// @desc: bit, part and indexed part selects, including multi-dimensional
// @lrm: 11.5.1
module m (
  input  logic [31:0]     a,
  input  logic [3:0][7:0] p,
  input  logic [2:0]      i,
  output logic [7:0]      y0, y1, y2, y3
);
  assign y0 = a[7:0];
  assign y1 = a[i*8 +: 8];
  assign y2 = a[31 -: 8];
  assign y3 = {p[2][7:4], p[i][3:0]};
endmodule
