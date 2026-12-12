// @test: preprocess
// @desc: `undefineall removes every user macro
// @lrm: 22.5.3
`define A 1
`define B 2
`undefineall
`ifdef A
  `define SEEN_A
`endif
`ifdef B
  `define SEEN_B
`endif
module m;
`ifdef SEEN_A
  logic a_still_defined;
`endif
endmodule
