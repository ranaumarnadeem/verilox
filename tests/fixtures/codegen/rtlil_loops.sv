// @test: codegen
// @desc: while and foreach loops become the cells of their iterations
// @lrm: VLX-RTLIL, 12.7.3, 12.7.4
// @top: top
module top (input logic clk, rst, we, input logic [1:0] at, input logic [3:0] d, output logic [3:0] y, output logic p);
  logic [3:0] m[4];
  always_ff @(posedge clk)
    if (rst) foreach (m[i]) m[i] <= '0;
    else if (we) m[at] <= d;
  always_comb begin
    int i;
    y = '0;
    i = 0;
    while (i < 4) begin
      y = y ^ m[i];
      i++;
    end
    p = '0;
    foreach (d[b]) p = p ^ d[b];
  end
endmodule
