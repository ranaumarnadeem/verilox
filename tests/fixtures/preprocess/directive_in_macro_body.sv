// @test: preprocess
// @desc: `ifdef inside a multi-line macro body is evaluated at expansion
// @lrm: 22.5.1, 22.6
// @define: WIDE
`define DECL(name) \
`ifdef WIDE \
  logic [63:0] name; \
`else \
  logic [31:0] name; \
`endif
module m;
  `DECL(data)
endmodule
