// @test: elab
// @desc: package localparam and typedef used in port widths through scoped names
// @lrm: 26.3
// @top: top
package p;
  localparam int W = 12;
  typedef logic [W-1:0] word_t;
endpackage

module top (input p::word_t a, output logic [p::W-1:0] y);
  assign y = a;
endmodule
