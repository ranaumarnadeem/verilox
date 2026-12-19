// @test: codegen
// @desc: $readmemh and $readmemb set the starting contents from a file next to the source
// @lrm: VLX-RTLIL, 21.4
// @top: top
module top (input logic clk, input logic [2:0] ad, output logic [7:0] q, r, output logic [3:0] t);
  logic [7:0] m1 [0:7];
  logic [7:0] m2 [15:8];
  logic [3:0] m4 [0:7];
  initial begin
    $readmemh("data/rtlil_readmem.hex", m1);
    $readmemh("data/rtlil_readmem_range.hex", m2, 12, 9);
    $readmemb("data/rtlil_readmem.bin", m4);
  end
  always_ff @(posedge clk) begin
    q <= m1[ad];
    r <= m2[{1'b1, ad}];
    t <= m4[ad];
  end
endmodule
