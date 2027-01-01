// @test: dataflow
// @desc: a pull counts where the other drivers of the net are z: assignments, gates, other bits, an instance, two equal pulls, and nets declared with a value
// @lrm: VLX-DATAFLOW, 28.10, 6.6.5, 10.3.4
// @top: top
module drives (input a, output y);
  assign y = ~a;
endmodule

module top (input [1:0] a, input s, t, output [1:0] y, z, v, w, output u, q, r);
  tri1 [1:0] one;
  assign one = s ? a : 2'bzz;
  tri0 [1:0] zero = s ? a : 2'bzz;
  wire bus;
  pullup p1 (bus), p2 (bus);
  assign bus = s ? a[0] : 1'bz;
  bufif0 (bus, a[1], t);
  tri1 [1:0] part;
  assign part[0] = t ? 1'bz : a[0];
  tri0 always_driven;
  assign always_driven = a[0] & s;
  tri1 from_below;
  drives u_drives (a[0], from_below);
  wire [1:0] light;
  assign (weak0, weak1) light = {s, t};
  assign light = t ? a : 2'bzz;
  assign y = one, z = zero, v = part, w = light;
  assign u = bus, q = always_driven, r = from_below;
endmodule
