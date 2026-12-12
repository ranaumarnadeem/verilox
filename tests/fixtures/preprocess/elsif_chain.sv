// @test: preprocess
// @desc: only the first true `elsif branch is taken even if later ones are true
// @lrm: 22.6
// @define: B
// @define: C
`ifdef A
  `define PICK 1
`elsif B
  `define PICK 2
`elsif C
  `define PICK 3
`else
  `define PICK 4
`endif
module m;
  localparam int P = `PICK;
endmodule
