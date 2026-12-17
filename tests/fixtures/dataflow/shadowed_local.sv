// @test: dataflow
// @desc: a local of an inner block is not the local of the same name around it
// @lrm: VLX-DATAFLOW, 6.21
// @top: top
module top (input logic [3:0] a, output logic [3:0] y);
  always_comb begin
    int k;
    k = 3;
    y = '0;
    begin
      int k;
      k = 1;
      y[k] = a[0];
    end
    y[k] = a[1];
  end
endmodule
