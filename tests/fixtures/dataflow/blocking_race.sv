// @test: dataflow
// @desc: a blocking assignment that another block reads on the same clock edge; uses in the same block, on the other edge and of loop variables that both blocks assign are not reported, W-RACE
// @lrm: VLX-DATAFLOW, 10.4
// @top: top
// @expect: warning
// @diag: W-RACE
module top (input logic clk, input logic [3:0] d, output logic [3:0] q, r, s, t, u);
  logic [3:0] a, b, c, own, mem [2];
  integer i;
  always @(posedge clk) begin
    a = d;
    b <= d;
    c = d;
    own = d;
    s <= own;
    mem[d[0]] = d;
    for (i = 0; i < 4; i = i + 1) t[i] <= d[3 - i];
  end
  always @(posedge clk) begin
    q <= a & b;
    if (mem[0][0]) u <= d;
    for (i = 0; i < 4; i = i + 1) r[i] <= d[i];
  end
  logic [3:0] late;
  always @(negedge clk) late <= c;
endmodule
