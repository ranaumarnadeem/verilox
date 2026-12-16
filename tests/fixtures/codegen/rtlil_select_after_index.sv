// @test: codegen
// @desc: member and bit selects after a run-time index, read and written
// @lrm: VLX-RTLIL, 7.4.5, 11.5.1
// @top: top
module top (
  input  struct packed {logic v; logic [2:0] t;} [3:0] a,
  input  logic [1:0] i, j,
  output logic y,
  output struct packed {logic v; logic [2:0] t;} [3:0] d
);
  assign y = a[i].t[j];
  always_comb begin
    d = a;
    d[i].v = 1'b0;
  end
endmodule
