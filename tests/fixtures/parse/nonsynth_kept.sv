// @test: parse
// @desc: initial blocks, delays and system tasks are kept in the tree with a note, not skipped
// @lrm: VLX-NONSYNTH, 9.2.1
// @diag: N-NONSYNTH
module m (input logic clk, output logic q);
  initial q = 1'b0;
  always @(posedge clk) q <= #1 ~q;
  initial begin
    #100;
    $display("done");
    $finish;
  end
endmodule
