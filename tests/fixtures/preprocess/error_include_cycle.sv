// @test: preprocess
// @desc: mutually recursive includes without guards are detected, not looped forever
// @lrm: 22.4
// @expect: error
// @diag: E-INCLUDE-CYCLE
// @include: inc
`include "cycle_a.svh"
module m;
endmodule
