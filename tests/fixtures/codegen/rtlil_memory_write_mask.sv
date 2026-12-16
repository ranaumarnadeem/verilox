// @test: codegen
// @desc: a memory with two ports, one writing part of a word; the later write wins
// @lrm: VLX-RTLIL, 7.4.6, 10.4.2
// @top: top
module top (
  input  logic       clk, we,
  input  logic [2:0] wa, ra,
  input  logic [7:0] d,
  output logic [7:0] q
);
  logic [7:0] mem [0:7];
  always_ff @(posedge clk) begin
    mem[ra][3:0] <= d[7:4];
    if (we) mem[wa] <= d;
    q <= mem[ra];
  end
endmodule
