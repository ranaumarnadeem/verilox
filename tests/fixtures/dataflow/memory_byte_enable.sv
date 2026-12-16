// @test: dataflow
// @desc: each write port of a memory has the bits of the word it writes
// @lrm: VLX-DATAFLOW, 7.4.6, 11.5.1
// @top: top
module top (
  input  logic        clk,
  input  logic [1:0]  be,
  input  logic [3:0]  addr,
  input  logic [15:0] wdata,
  output logic [7:0]  high
);
  logic [15:0] mem [16];
  always_ff @(posedge clk)
    for (int i = 0; i < 2; i++)
      if (be[i]) mem[addr][8*i +: 8] <= wdata[8*i +: 8];
  assign high = mem[addr][15:8];
endmodule
