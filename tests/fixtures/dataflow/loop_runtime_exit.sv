// @test: dataflow
// @desc: a loop that a signal can end early, each iteration under the condition of those before
// @lrm: VLX-DATAFLOW, 12.7.1, 12.7.4
// @top: top
module top (input logic [2:0] a, b, output logic [1:0] first, output logic [2:0] y);
  always_comb begin
    logic hit;
    hit = 0;
    first = 3;
    for (int i = 0; i < 3 && !hit; i++)
      if (a[i]) begin
        hit = 1;
        first = 2'(i);
      end
  end
  always_comb begin
    int i;
    y = '0;
    i = 0;
    while (i < 3 && !b[i]) begin
      y[i] = a[i];
      i++;
    end
  end
endmodule
