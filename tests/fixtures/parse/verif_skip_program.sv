// @test: parse
// @desc: program block is skipped as a whole, the module after it parses
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
program automatic test_prog (input logic clk);
  initial begin
    @(posedge clk);
    $display("hello");
  end
endprogram

module m (input logic a, output logic y);
  assign y = a;
endmodule
