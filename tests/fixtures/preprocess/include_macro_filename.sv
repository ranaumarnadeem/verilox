// @test: preprocess
// @desc: `include with a macro that expands to the file name
// @lrm: 22.4, 22.5.1
// @include: inc
`define HDR "defs.svh"
`include `HDR
module m (output logic [`BUS_W-1:0] y);
  assign y = '0;
endmodule
