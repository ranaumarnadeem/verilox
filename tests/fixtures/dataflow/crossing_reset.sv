// @test: dataflow
// @desc: an asynchronous reset made in one clock domain and used in another, bare and with a synchronous release
// @lrm: VLX-DATAFLOW, 9.4.2.2
// @top: top
// @expect: ok
module top (
  input logic ca, cb, rst_n, kill, d,
  output logic q, r, s
);
  logic soft_n, own;
  logic [1:0] sync;
  always_ff @(posedge ca or negedge rst_n)
    if (!rst_n) soft_n <= 1'b0; else soft_n <= ~kill;
  always_ff @(posedge cb or negedge soft_n)
    if (!soft_n) q <= 1'b0; else q <= d;
  always_ff @(posedge cb or negedge soft_n)
    if (!soft_n) sync <= 2'b0; else sync <= {sync[0], 1'b1};
  assign own = sync[1];
  always_ff @(posedge cb or negedge own)
    if (!own) r <= 1'b0; else r <= d;
  always_ff @(posedge ca or negedge soft_n)
    if (!soft_n) s <= 1'b0; else s <= d;
endmodule
