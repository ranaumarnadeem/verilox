// @test: dataflow
// @desc: mem (16 x 8) is a memory: one write port (clk, we, waddr, wdata), one asynchronous read port (raddr, rdata)
// @lrm: VLX-DATAFLOW, 7.4
// @top: top
module top (
  input  logic       clk, we,
  input  logic [3:0] waddr, raddr,
  input  logic [7:0] wdata,
  output logic [7:0] rdata
);
  logic [7:0] mem [16];

  always_ff @(posedge clk)
    if (we) mem[waddr] <= wdata;

  assign rdata = mem[raddr];
endmodule
