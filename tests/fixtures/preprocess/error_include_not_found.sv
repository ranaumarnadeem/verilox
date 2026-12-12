// @test: preprocess
// @desc: missing include file names the file and the search path
// @lrm: 22.4
// @expect: error
// @diag: E-INCLUDE-NOT-FOUND
`include "does_not_exist.svh"
module m;
endmodule
