// @test: lex
// @desc: under `begin_keywords "1364-2005", logic and bit are ordinary identifiers
// @lrm: 22.14, 5.6.2
`begin_keywords "1364-2005"
module m (input wire logic, output wire bit);
  assign bit = logic;
endmodule
`end_keywords
