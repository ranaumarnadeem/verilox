// @test: dataflow
// @desc: what one clock domain reads from another, bare, through a two-stage synchronizer and under an enable; gated and divided clocks stay in the domain of their source
// @lrm: VLX-DATAFLOW, 9.4.2
// @top: top
// @expect: ok
module sync (input logic clk, d, output logic q);
  logic [1:0] s;
  always_ff @(posedge clk) s <= {s[0], d};
  assign q = s[1];
endmodule
module top (
  input logic ca, cb, en, input logic [3:0] d,
  output logic [3:0] held, sum, output logic slow, fast, z
);
  logic [3:0] a;
  logic req, seen, half, gate;
  always_ff @(posedge ca) begin a <= d; req <= ^d; end
  sync u_sync (.clk(cb), .d(req), .q(seen));
  always_ff @(posedge cb) if (seen) held <= a;
  always_ff @(posedge cb) sum <= a + held;
  always_ff @(negedge cb) z <= req & seen;
  always_ff @(posedge ca) half <= ~half;
  always_ff @(posedge half) slow <= req;
  always_latch if (!ca) gate = en;
  always_ff @(posedge (ca & gate)) fast <= req;
endmodule
