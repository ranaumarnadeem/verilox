// @test: codegen
// @desc: an array written and read at a variable index is a memory; a bit select at one is a shift
// @lrm: VLX-RTLIL, 7.4.6, 11.5.1
// @top: top
module top (
    input  logic       clk,
    input  logic       we,
    input  logic [1:0] waddr,
    input  logic [1:0] raddr,
    input  logic [3:0] wdata,
    output logic [3:0] rdata,
    output logic [1:0] field
);
  logic [3:0] mem [4];
  always_ff @(posedge clk)
    if (we) mem[waddr] <= wdata;
  assign rdata = mem[raddr];
  assign field = wdata[raddr +: 2];
endmodule
