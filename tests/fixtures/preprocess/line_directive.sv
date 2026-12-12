// @test: preprocess
// @desc: `line makes following locations report as orig.v line 100
// @lrm: 22.12
`line 100 "orig.v" 0
module m;
  logic reported_at_orig_v_101;
endmodule
