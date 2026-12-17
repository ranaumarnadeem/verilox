// @test: dataflow
// @desc: the variable of an inner loop keeps its value for the next iteration of the outer one
// @lrm: VLX-DATAFLOW, 12.7.1
// @top: top
module top (input logic [3:0] a, output logic [1:0] y, output logic [5:0] z);
  integer k;
  always_comb begin
    k = 0;
    for (int j = 0; j < 2; j++) begin
      y[j] = a[k];
      for (k = 0; k < 3; k = k + 1) z[j * 3 + k] = a[k];
    end
  end
endmodule
