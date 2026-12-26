// @test: dataflow
// @desc: a list with the whole vector or every element covers a run-time index into it; bits of a signal that something else drives count, although the block assigns other bits, W-SENSITIVITY
// @lrm: VLX-DATAFLOW, 9.4.2.1
// @top: top
// @expect: warning
// @diag: W-SENSITIVITY
module top (
  input logic [7:0] v, input logic [2:0] i, input logic a, b,
  output logic x, y, z
);
  logic [7:0] mem [0:1];
  logic [7:0] t;
  always_comb for (int k = 0; k < 2; k++) mem[k] = v;
  always @(v or i) x = v[i];
  always @(mem[0], mem[1], i) y = mem[i[0]][0];
  assign t[7:4] = {4{b}};
  always @(a) begin
    t[0] = a;
    t[3:1] = {3{t[7]}};
  end
  always @(i) z = v[i];
endmodule
