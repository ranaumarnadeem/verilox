// @test: parse
// @desc: default disable iff is skipped with a warning
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
module m (input logic clk, rst_n, output logic q);
  default disable iff (!rst_n);
  assign q = clk;
endmodule
