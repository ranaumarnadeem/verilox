// @test: dataflow
// @desc: g[0].t and g[1].t are separate signals named by generate path; g[i].t is driven by a[i] and drives y[i]
// @lrm: VLX-DATAFLOW, 27.4
// @top: top
module top (input logic [1:0] a, output logic [1:0] y);
  for (genvar i = 0; i < 2; i++) begin : g
    logic t;
    assign t    = ~a[i];
    assign y[i] = t;
  end
endmodule
