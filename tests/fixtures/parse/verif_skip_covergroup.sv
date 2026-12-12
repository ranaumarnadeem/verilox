// @test: parse
// @desc: covergroup inside a module is skipped, surrounding RTL kept
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
module m (input logic clk, input logic [1:0] s, output logic [1:0] q);
  always_ff @(posedge clk) q <= s;
  covergroup cg @(posedge clk);
    coverpoint s;
  endgroup
  cg cg_inst = new();
endmodule
