// @test: dataflow
// @desc: loops whose iterations depend on signals give unknown values over all they read; W-LOOP-UNROLL
// @lrm: VLX-DATAFLOW, 12.7.1, 12.7.2, 12.7.4
// @top: top
// @expect: warning
// @diag: W-LOOP-UNROLL
module top (input logic [3:0] a, b, n, output logic [3:0] ones, r, s, t);
  always_comb begin
    logic [3:0] left;
    ones = '0;
    left = a;
    while (left != 0) begin
      ones = ones + left[0];
      left = left >> 1;
    end
  end
  always_comb begin
    r = b;
    repeat (n) r = r ^ a;
  end
  always_comb begin
    s = '0;
    for (int i = 0; i < 4; i++)
      if (a[i]) i = 4;
      else s[i] = b[i];
  end
  always_comb begin
    logic [3:0] queue[$];
    t = a;
    foreach (queue[i]) t = t + queue[i];
  end
endmodule
