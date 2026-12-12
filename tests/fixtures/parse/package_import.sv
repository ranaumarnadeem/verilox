// @test: parse
// @desc: package with parameter, typedef and function; header import and scoped call
// @lrm: 26.2, 26.3
package cfg_pkg;
  parameter int W = 16;
  typedef logic [W-1:0] word_t;
  function automatic word_t inc(word_t x);
    return x + 1'b1;
  endfunction
endpackage

module m import cfg_pkg::*; (input word_t a, output word_t y);
  assign y = cfg_pkg::inc(a);
endmodule
