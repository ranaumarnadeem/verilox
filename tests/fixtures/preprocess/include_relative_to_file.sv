// @test: preprocess
// @desc: an include inside sub/ finds its sibling relative to the including file
// @lrm: 22.4
// @include: inc
`include "sub/inner.svh"
module m (output logic [`INNER_W-1:0] y);
  assign y = '0;
endmodule
