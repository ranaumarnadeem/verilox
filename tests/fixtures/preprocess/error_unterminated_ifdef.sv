// @test: preprocess
// @desc: `ifdef without `endif is reported at the `ifdef
// @lrm: 22.6
// @expect: error
// @diag: E-UNTERMINATED-CONDITIONAL
module m;
endmodule
`ifdef SOMETHING
module n;
endmodule
