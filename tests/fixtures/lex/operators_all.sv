// @test: lex
// @desc: every operator token with longest match (<<<=, ==?, <->, +:, -:)
// @lrm: 5.5, 11.3
module m (
  input  logic [7:0] a, b,
  output logic [7:0] y,
  output logic       z0, z1, z2, z3, z4, z5
);
  always_comb begin
    y = a;
    y <<= 1; y >>= 1; y <<<= 1; y >>>= 1;
    y += b; y -= b; y *= 2; y /= 2; y %= 3;
    y &= b; y |= b; y ^= b;
    y[3:0] = a[0 +: 4] ^ b[7 -: 4];
    z0 = (a === b) || (a !== b);
    z1 = (a ==? 8'b1x0z_1010) && (a !=? b);
    z2 = (a[0] -> b[0]);
    z3 = (a[1] <-> b[1]);
    z4 = ~&a | ~|b ^ ~^a;
    z5 = a ** 2 > b;
  end
endmodule
