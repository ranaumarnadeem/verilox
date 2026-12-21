// @test: parse
// @desc: tagged union types and tagged expressions without a value, with a parenthesized value, a pattern value and a nested tagged value
// @lrm: 7.3.2, 11.9
module m;
  typedef union tagged { void Invalid; int Valid; } u_int;
  typedef union tagged { u_int Inner; struct { int x, y; } Pt; } outer_t;
  u_int a, b;
  outer_t o, p;
  initial begin
    a = tagged Invalid;
    b = tagged Valid (42);
    o = tagged Inner tagged Valid (7);
    p = tagged Pt '{1, 2};
  end
endmodule
