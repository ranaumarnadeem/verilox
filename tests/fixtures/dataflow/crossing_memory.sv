// @test: dataflow
// @desc: a memory written in one clock domain and read in another
// @lrm: VLX-DATAFLOW, 7.4
// @top: top
// @expect: ok
module top (
  input logic ca, cb, we, re, input logic [1:0] wa, ra, input logic [7:0] d,
  output logic [7:0] q
);
  logic [7:0] mem [4];
  logic clear;
  always_ff @(posedge ca) if (we) mem[wa] <= clear ? 8'h0 : d;
  always_ff @(posedge cb) if (re) q <= mem[ra];
  always_ff @(posedge cb) clear <= re;
endmodule
