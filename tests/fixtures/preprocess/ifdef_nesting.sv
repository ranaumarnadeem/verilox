// @test: preprocess
// @desc: nested `ifdef/`elsif/`else with a define passed on the command line
// @lrm: 22.6
// @define: FPGA
`ifdef FPGA
  `ifdef ASIC
    `define TARGET "both"
  `else
    `define TARGET "fpga"
  `endif
`elsif ASIC
  `define TARGET "asic"
`else
  `define TARGET "none"
`endif
module m;
  localparam string T = `TARGET;
endmodule
