// @test: dataflow
// @desc: repeat runs its body as often as its count says, also in a clocked process with a counter
// @lrm: VLX-DATAFLOW, 12.7.2
// @top: top
module top (input logic clk, input logic [3:0] a, output logic [2:0] n, none, output logic [3:0] q);
  always_comb begin
    n = '0;
    repeat (3) n = n + 1;
    none = '0;
    repeat (0) none = '1;
  end
  always_ff @(posedge clk) begin
    int i;
    i = 0;
    repeat (4) begin
      q[i] <= a[3 - i];
      i++;
    end
  end
endmodule
