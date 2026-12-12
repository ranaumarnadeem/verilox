// @test: preprocess
// @desc: `endif without a matching `ifdef
// @lrm: 22.6
// @expect: error
// @diag: E-STRAY-DIRECTIVE
module m;
endmodule
`endif
