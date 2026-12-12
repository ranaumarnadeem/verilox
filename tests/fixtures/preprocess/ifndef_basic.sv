// @test: preprocess
// @desc: `ifndef with and without an else branch
// @lrm: 22.6
`ifndef MISSING
  `define TAKEN_IFNDEF
`endif
`define PRESENT
`ifndef PRESENT
  `define WRONG
`else
  `define TAKEN_ELSE
`endif
module m;
`ifdef TAKEN_IFNDEF
  logic a;
`endif
`ifdef TAKEN_ELSE
  logic b;
`endif
endmodule
