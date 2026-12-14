// @test: codegen
// @desc: a register with async reset gets one sync rule per edge; a unique case leaves unmatched values undefined
// @lrm: VLX-RTLIL, 9.4.2, 12.5.3
// @top: top
module top (
    input  logic       clk,
    input  logic       rst_n,
    input  logic [1:0] op,
    input  logic [7:0] d,
    output logic [7:0] q,
    output logic [7:0] r
);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q <= '0;
    else q <= d;
  always_comb begin
    unique case (op)
      2'd0: r = d;
      2'd1: r = ~d;
      2'd2: r = q;
    endcase
  end
endmodule
