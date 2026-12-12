// @test: parse
// @desc: continuous assigns with delay, strength and several targets
// @lrm: 10.3
module m (input wire a, b, output wire y0, y1, y2, y3);
  assign #1 y0 = a;
  assign (strong0, weak1) y1 = b;
  assign y2 = a, y3 = b;
endmodule
