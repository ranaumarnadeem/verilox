// @test: lex
// @desc: non-ASCII text in comments and strings is preserved byte for byte
// @lrm: 5.4
// تبصرہ: یہ ایک تبصرہ ہے
module m; /* コメント */
  localparam string S = "café";
endmodule
