// @test: preprocess
// @desc: redefining a macro warns and the last definition wins
// @lrm: 22.5.1
// @expect: warning
// @diag: W-MACRO-REDEFINED
`define W 4
`define W 8
module m (output logic [`W-1:0] y);
  assign y = '0;
endmodule
