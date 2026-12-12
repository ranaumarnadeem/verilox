// @test: parse
// @desc: clocking block inside a module is skipped
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
module m (input logic clk, a, output logic y);
  clocking cb @(posedge clk);
    default input #1step output #0;
    input a;
  endclocking
  assign y = a;
endmodule
