// @test: dataflow
// @desc: scan chains and synchronizers that move their bits with a shift operator
// @lrm: VLX-DATAFLOW, 11.4.10
// @top: top
// @expect: ok
// @constant: top.se=1
// @scan: top.so
module top (
  input logic clk, other, se, si, input logic [3:0] d,
  output logic so, y
);
  logic [3:0] up, down;
  logic [1:0] sync;
  logic a;
  always_ff @(posedge clk)
    if (se) up <= (up << 1) | 4'(si); else up <= d;
  always_ff @(posedge clk)
    if (se) down <= (down >> 1) | {up[3], 3'b0}; else down <= ~d;
  assign so = down[0];
  always_ff @(posedge other) a <= si;
  always_ff @(posedge clk) sync <= (sync << 1) | a;
  assign y = sync[1];
endmodule
