// @test: dataflow
// @desc: pullup, pulldown, tri0 and tri1 are constants on a net without another driver, per bit; with one, or on an inout port, the pull is unknown and is not a second driver; W-UNFOLLOWED
// @lrm: VLX-DATAFLOW, 28.10, 6.6.5
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
module buffer (input a, output y);
  assign y = a;
endmodule

module top (
  input a, en, inout pad,
  output high, low, shared, from_child, output [1:0] bits, output undriven, driven
);
  pullup (high), (pad);
  pulldown (low);
  pullup (shared);
  bufif1 (shared, a, en);
  pulldown (from_child);
  buffer u_buffer (a, from_child);
  pullup (bits[0]);
  assign bits[1] = a;
  tri1 one;
  tri0 zero;
  bufif0 (zero, a, en);
  tri1 given = a;
  bufif1 (given, a, en);
  assign undriven = one;
  assign driven = zero;
endmodule
