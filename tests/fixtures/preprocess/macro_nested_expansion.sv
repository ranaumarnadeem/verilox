// @test: preprocess
// @desc: macros used inside macro bodies and inside actual arguments
// @lrm: 22.5.1
`define W 8
`define VEC(n) logic [n-1:0]
`define PAIR(t, a, b) t a; t b;
module m;
  `PAIR(`VEC(`W), x, y)
endmodule
