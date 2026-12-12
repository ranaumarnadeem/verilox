// @test: preprocess
// @desc: `__FILE__ expands to the file name, `__LINE__ to the current line (7)
// @lrm: 22.13
module m;
  localparam string F = `__FILE__;
  localparam int    L = `__LINE__;
endmodule
