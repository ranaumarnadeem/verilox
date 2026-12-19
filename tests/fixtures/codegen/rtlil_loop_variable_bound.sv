// @test: codegen
// @desc: a loop bounded by a signal unrolls until the widths of the operands decide the condition
// @lrm: VLX-RTLIL, 12.7.1
// @top: top
module top (input logic [7:0] a, input logic [1:0] n, input logic m,
            output logic [7:0] y, z);
  always_comb begin
    y = 0;
    for (int i = 0; i <= n; i++) y = y + a[i];
    z = 0;
    for (int i = 0; i < n; i++)
      for (int j = 0; j < m; j++) z = z ^ (a >> (i + j));
  end
endmodule
