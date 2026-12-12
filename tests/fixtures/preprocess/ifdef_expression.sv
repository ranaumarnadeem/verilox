// @test: preprocess
// @desc: 1800-2023 `ifdef expressions with &&, ||, ! and ->; t1 and t2 kept, wrong dropped
// @lrm: 22.6
// @define: FPGA
// @define: FAST
module m;
`ifdef (FPGA && !ASIC)
  logic t1;
`endif
`ifdef (ASIC || FAST)
  logic t2;
`endif
`ifndef (FPGA -> FAST)
  logic wrong;
`endif
endmodule
