// @test: parse
// @desc: built-in gate primitives with and without instance names, delays, strengths
// @lrm: 28.3
module m (a, b, en, y0, y1, y2, y3, y4);
  input a, b, en;
  output y0, y1, y2, y3, y4;
  and  g0 (y0, a, b);
  nand #2 (y1, a, b);
  xor  (strong0, strong1) g2 (y2, a, b);
  bufif0 g3 (y3, a, en);
  not  #(1, 2) g4 (y4, a);
endmodule
