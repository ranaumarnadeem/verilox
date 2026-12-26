// @test: dataflow
// @desc: a short part select on the right side reads zeros above its bits when other bits are assigned later
// @lrm: VLX-DATAFLOW, 11.5.1, 11.6
// @top: top
// @expect: ok
module top (input logic [2:0] a, input logic s, output logic [3:0] y);
  always_comb begin
    y = a[1:1];
    if (s) y[2:1] = a[1:0];
  end
endmodule
