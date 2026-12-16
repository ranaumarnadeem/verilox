// @test: dataflow
// @desc: break skips the later iterations, continue the rest of one, and the loop variable keeps its value
// @lrm: VLX-DATAFLOW, 12.8
// @top: top
module top (input logic [2:0] a, b, output logic [1:0] first, output logic [2:0] y);
  always_comb begin
    int i;
    for (i = 0; i < 3; i++) if (a[i]) break;
    first = 2'(i);
  end
  always_comb begin
    y = '0;
    for (int k = 0; k < 3; k++) begin
      if (b[k]) continue;
      y[k] = a[k];
    end
  end
endmodule
