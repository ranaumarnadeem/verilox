// @test: parse
// @desc: for, while, do-while, repeat, forever and foreach
// @lrm: 12.7
module m (input logic [7:0] a, output logic [3:0] n);
  logic [7:0] arr [4];
  always_comb begin
    n = 0;
    for (int i = 0; i < 8; i++) n += a[i];
    foreach (arr[k]) arr[k] = a;
  end
  initial begin
    int j = 0;
    while (j < 3) j++;
    do j--; while (j > 0);
    repeat (2) j++;
    forever #10 j++;
  end
endmodule
