// @test: lex
// @desc: string escapes: newline, tab, backslash, quote, \v \f \a, octal and hex
// @lrm: 5.9
module m;
  localparam string S = "\n\t\\\"\v\f\a\101\x41";
endmodule
