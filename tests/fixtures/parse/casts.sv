// @test: parse
// @desc: type, size, sign and typedef casts
// @lrm: 6.24
typedef logic [3:0] nib_t;
module m (
  input  logic [7:0]  x,
  output logic [15:0] y,
  output int          i,
  output nib_t        n,
  output logic [7:0]  u
);
  assign i = int'(x);
  assign y = 16'(x);
  assign n = nib_t'(x >> 4);
  assign u = unsigned'(signed'(x));
endmodule
