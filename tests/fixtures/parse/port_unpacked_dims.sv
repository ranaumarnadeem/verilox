// @test: parse
// @desc: ports with packed and unpacked dimensions
// @lrm: 23.2.2.2, 7.4
module m (
  input  logic [7:0]      mem [4],
  input  logic [3:0][7:0] packed2d,
  output logic [7:0]      out [0:3][2]
);
endmodule
