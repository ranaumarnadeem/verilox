// @test: dataflow
// @desc: clocks of endless loops are one round and leave the rounds of other loops alone, loops that a break or a task ends are unrolled, and do while (0) runs once
// @lrm: VLX-DATAFLOW, 12.7.2, 12.7.4, 12.7.5, 12.7.6, 9.6.2
// @top: top
module top (input logic [3:0] a, output logic [3:0] once, broken, called);
  initial begin
    automatic logic clk = 0;
    automatic logic [7:0] ticks = 0;
    forever begin
      #5 clk = !clk;
      ticks = ticks + 1;
    end
  end
  initial begin
    automatic logic slow = 0;
    while (1) #9 slow = !slow;
  end
  initial begin
    automatic logic late = 0;
    repeat (100000) #7 late = !late;
  end
  always_comb do once = a; while (0);
  always_comb begin
    int i;
    i = 0;
    while (1) begin
      broken[i] = a[3 - i];
      if (i == 3) break;
      i++;
    end
  end
  task automatic leave(); disable run; endtask
  always_comb begin : run
    forever begin
      called = ~a;
      leave();
    end
  end
endmodule
