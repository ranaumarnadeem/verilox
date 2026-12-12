// @test: preprocess
// @desc: `include through an include dir; the second include is a no-op due to its guard
// @lrm: 22.4, 22.6
// @include: inc
`include "defs.svh"
`include "defs.svh"
module m (output logic [`BUS_W-1:0] y);
  assign y = '0;
endmodule
