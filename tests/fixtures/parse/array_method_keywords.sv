// @test: parse
// @desc: array methods named by keywords, methods without parentheses and with clauses
// @lrm: 7.12
module top (input logic [3:0] a [4], output logic [3:0] x, o, n, s, f);
  logic [3:0] q [$];
  assign x = a.xor();
  assign o = a.or;
  assign n = a.and();
  always_comb begin
    s = a.sum() with (item + 1);
    q = a.unique();
    q = a.find_first with (item > 3);
    f = q[0];
  end
endmodule
