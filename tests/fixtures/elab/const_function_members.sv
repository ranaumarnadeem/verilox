// @test: elab
// @desc: a constant function assigns members, part selects, elements and concatenations of its variables; A=11 B=52 C=8'hA5 D=4 E=9
// @lrm: 13.4.3, 7.2.1, 11.4.12
// @top: top
package p;
  typedef struct packed {int e; int m;} enc_t;
  function automatic enc_t widest(input logic [1:0] on);
    enc_t r;
    r = '0;
    if (on[0]) r.e = 8;
    if (on[1]) begin r.e += 3; r.m = 52; end
    return r;
  endfunction
  function automatic logic [7:0] swap(input logic [7:0] x);
    logic [7:0] r;
    r[7:4] = x[3:0];
    r[3:0] = x[7:4];
    return r;
  endfunction
  function automatic int second(input int x);
    int v [2];
    v[0] = x; v[1] = x;
    v[1]++;
    {v[0]} = 1;
    return v[1];
  endfunction
endpackage
module top;
  localparam p::enc_t R = p::widest(2'b11);
  localparam int A = R.e, B = R.m;
  localparam logic [7:0] C = p::swap(8'h5A);
  localparam int D = p::second(3);
  localparam int E = p::second(8);
endmodule
