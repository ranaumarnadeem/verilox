// @test: parse
// @desc: let declarations with typed, untyped and default formals, and without formals
// @lrm: 11.12
module m (input logic [7:0] a, b, output logic [7:0] y);
  let add(x, y) = x + y;
  let pick(logic [7:0] x, untyped z = 8'h0f) = x & z;
  let both = a & b;
  assign y = add(pick(a), both);
endmodule
