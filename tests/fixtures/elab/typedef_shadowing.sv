// @test: elab
// @desc: the module's word_t (8 bits) shadows wildcard-imported p::word_t (4 bits); p::word_t still reachable
// @lrm: 6.18, 26.3
// @top: top
package p;
  typedef logic [3:0] word_t;
endpackage

module top (input logic [7:0] a, output logic [7:0] y, output logic [3:0] z);
  import p::*;
  typedef logic [7:0] word_t;
  word_t    w;   // 8 bits
  p::word_t pw;  // 4 bits
  assign w  = a;
  assign pw = a[3:0];
  assign y  = w;
  assign z  = pw;
endmodule
