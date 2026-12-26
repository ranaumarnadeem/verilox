// @test: dataflow
// @desc: signals and bits a block reads that its sensitivity list lacks, W-SENSITIVITY; complete lists, constants and what the block itself assigns are not reported
// @lrm: VLX-DATAFLOW, 9.4.2.1, 9.4.2.2
// @top: top
// @expect: warning
// @diag: W-SENSITIVITY
// @diag: W-LATCH-INFERRED
module top (
  input logic a, b, en, input logic [3:0] v, input logic [1:0] i,
  output logic x, y, z, w, q, m
);
  logic [3:0] mem [0:3];
  logic limit = 1'b1;
  always @(a) x = a & b;
  always @(v[3:2]) y = ^v;
  always @(a, b, en) if (en) z = a & limit; else z = b;
  always @(a or v) begin
    w = a;
    w = w ^ v[0];
  end
  always @(en) if (en) q = a;
  always @(v) mem[v[1:0]] = v;
  always @(i) m = mem[i][0];
endmodule
