// @test: parse
// @desc: initial and final blocks are kept with a note
// @lrm: 9.2.1, 9.2.3, VLX-NONSYNTH
// @diag: N-NONSYNTH
module m;
  logic x;
  initial x = 1'b0;
  final $display("x=%b", x);
endmodule
