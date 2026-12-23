// @test: elab
// @desc: the dimensions of a declaration are outside the unpacked dimensions of its type, for variables, parameters and structure members
// @lrm: 7.4.4, 6.18
// @top: top
module top (output int y, z);
  typedef int row_t [3];
  localparam row_t P [2] = '{'{1, 2, 3}, '{4, 5, 6}};
  localparam int A = P[1][2];
  localparam int B = $size(P);
  localparam int C = $size(P, 2);
  row_t m [2];
  assign m = '{'{1, 2, 3}, '{4, 5, 6}};
  assign y = m[1][2];
  assign z = A + B + C;
endmodule
