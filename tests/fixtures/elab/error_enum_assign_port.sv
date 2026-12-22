// @test: elab
// @desc: an integer connected to an enum input port, a non-enum output port connected to an enum variable and an integer passed for an enum argument are errors; values of the type and casts are not
// @lrm: 6.19.3, 23.3.3, 13.5
// @top: top
// @expect: error
// @diag: E-ENUM-ASSIGN
package p;
  typedef enum logic [1:0] {A, B, C} abc_t;
endpackage
module leaf (input p::abc_t s, output p::abc_t t, output logic [1:0] raw);
  assign t = s;
  assign raw = s;
endmodule
module top (input logic [1:0] d, output logic [1:0] y);
  import p::*;
  abc_t s, t1, t2, t3, r;
  logic [1:0] w1, w2;
  function automatic abc_t next(abc_t x);
    return x == A ? B : C;
  endfunction
  assign s = abc_t'(d);
  leaf bad_in (.s(d), .t(t1), .raw(w1));
  leaf bad_out (.s(s), .t(t2), .raw(r));
  leaf good (.s(abc_t'(d)), .t(t3), .raw(w2));
  assign y = next(s) ^ next(d) ^ next(abc_t'(d)) ^ t1 ^ t2 ^ t3 ^ w1 ^ w2 ^ r;
endmodule
