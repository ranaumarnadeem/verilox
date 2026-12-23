// @test: dataflow
// @desc: write ports of a memory on two bits of one vector have two clocks
// @lrm: VLX-DATAFLOW, 9.4.2
// @top: top
module top (
  input  logic [1:0] ck,
  input  logic [1:0] we, a0, a1,
  input  logic [7:0] d0, d1,
  output logic [7:0] q
);
  logic [7:0] mem [4];
  always @(posedge ck[0]) if (we[0]) mem[a0] <= d0;
  always @(negedge ck[1]) if (we[1]) mem[a1] <= d1;
  assign q = mem[a0];
endmodule
