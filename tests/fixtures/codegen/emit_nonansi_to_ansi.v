// @test: codegen
// @desc: normalized emitter rewrites non-ANSI ports as an ANSI header
// @lrm: VLX-EMIT, 23.2.2
module m (a, y);
  input  [3:0] a;
  output [3:0] y;
  assign y = a;
endmodule
