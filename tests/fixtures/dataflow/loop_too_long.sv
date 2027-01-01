// @test: dataflow
// @desc: loops with too many rounds are one round and take none from the loops after them
// @lrm: VLX-DATAFLOW, 12.7.1, 12.7.2, 12.7.3, 12.7.4, 9.4.1
// @top: top
module top (input logic [3:0] a, output logic few, output logic [3:0] y, output logic [7:0] q);
  logic [7:0] rom [0:15];
  initial begin
    automatic logic fast = 0;
    for (int i = 0; i < 1000000; i++) #5 fast = !fast;
  end
  initial begin
    automatic logic slow = 0;
    automatic int n = 900000;
    while (n > 0) begin
      #7 slow = !slow;
      n = n - 3;
    end
  end
  initial begin
    automatic logic both = 0;
    for (int i = 0; i < 100000; i++) for (int j = i; j < 100000; j++) #1 both = !both;
  end
  initial begin
    automatic logic up = 0;
    repeat (60000) #9 up = !up;
  end
  initial begin
    few = 0;
    for (int i = 0; i < 7; i++) #2 few = !few;
  end
  initial foreach (rom[k]) rom[k] = 8'(k * k);
  always_comb for (int i = 0; i < 4; i++) y[i] = a[3 - i];
  assign q = rom[a];
endmodule
