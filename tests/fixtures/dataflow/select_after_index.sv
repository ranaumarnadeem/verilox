// @test: dataflow
// @desc: a member or bit select after an index keeps both, whether the index is constant or not
// @lrm: VLX-DATAFLOW, 7.4.5, 11.5.1
// @top: top
module top (
  input  struct packed {logic v; logic [2:0] t; logic [3:0] d;} [3:0] a,
  input  logic [1:0] i, j,
  output logic y0, y1, y3,
  output logic [1:0] y2
);
  assign y0 = a[2].v;
  assign y1 = a[i].v;
  assign y2 = a[i].d[2:1];
  assign y3 = a[i].d[j];
endmodule
