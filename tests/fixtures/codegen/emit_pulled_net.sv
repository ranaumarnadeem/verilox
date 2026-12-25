// @test: codegen
// @desc: elaborated output keeps the pull of tri0 and tri1 nets as an assignment that gives way to other drivers, and alias and event as written
// @lrm: VLX-EMIT, 6.6.5, 10.3.4, 10.11, 15.5.1
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
module top (input a, en, output y, output [1:0] z, joined);
  tri1 one;
  tri0 [1:0] zero;
  bufif1 (one, a, en);
  assign y = one;
  assign z = zero;
  wire [1:0] bits = {a, en};
  alias joined = bits;
  event done;
  always @(posedge en) -> done;
endmodule
