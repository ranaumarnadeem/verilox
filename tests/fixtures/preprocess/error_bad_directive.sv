// @test: preprocess
// @desc: `default_nettype with a word that is not a net type and `timescale with precision coarser than its unit are reported; the module still preprocesses
// @lrm: 22.7, 22.8
// @expect: error
// @diag: E-BAD-DIRECTIVE
`default_nettype bogus
`timescale 1ns / 10ns
module m (input logic a, output logic y);
  assign y = a;
endmodule
