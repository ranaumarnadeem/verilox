// @test: dataflow
// @desc: a loop bounded by a signal runs once per value the bound can have, each step guarded
// @lrm: VLX-DATAFLOW, 12.7.1
// @top: top
module top (input logic [3:0] a, input logic [1:0] n, output logic [3:0] y);
  always_comb begin
    y = 0;
    for (int i = 0; i < n; i++) y = y ^ (a << i);
  end
endmodule
