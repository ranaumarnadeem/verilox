// @test: codegen
// @desc: preprocessor directives survive a CST round-trip (directives kept as trivia)
// @lrm: VLX-ROUNDTRIP, 22.5.1, 22.6
`define W 4
module m (input logic [`W-1:0] a, output logic [`W-1:0] y);
`ifdef INVERT
  assign y = ~a;
`else
  assign y = a;
`endif
endmodule
