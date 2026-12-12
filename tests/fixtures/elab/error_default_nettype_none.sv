// @test: elab
// @desc: with `default_nettype none an undeclared net is an error, not an implicit wire
// @lrm: 22.8, 6.10
// @top: top
// @expect: error
// @diag: E-UNDECLARED
`default_nettype none
module top (input wire a, output wire y);
  assign t = a;
  assign y = t;
endmodule
`default_nettype wire
