// @test: parse
// @desc: net kinds, strengths, delays and net declaration assignments
// @lrm: 6.7
module m (input logic a, b);
  wire         w0;
  tri   [3:0]  t0;
  wand         wa;
  wor          wo;
  uwire        uw = a;
  supply0      gnd;
  supply1      vdd;
  wire #2      dly;
  wire (strong0, weak1) st = b;
  trireg (small) tr;
endmodule
