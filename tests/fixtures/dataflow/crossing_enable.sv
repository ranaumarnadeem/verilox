// @test: dataflow
// @desc: an enable protects data only when registers of the receiving domain make it, not another domain or a top-level input
// @lrm: VLX-DATAFLOW, 9.4.2
// @top: top
// @expect: ok
module top (
  input logic ca, cb, cc, take, d,
  output logic own, foreign, direct
);
  logic a, b, c;
  always_ff @(posedge ca) a <= d;
  always_ff @(posedge cb) b <= ~b;
  always_ff @(posedge cc) c <= ~c;
  always_ff @(posedge cb) if (b & take) own <= a;
  always_ff @(posedge cb) if (c) foreign <= a;
  always_ff @(posedge cb) if (take) direct <= a;
endmodule
