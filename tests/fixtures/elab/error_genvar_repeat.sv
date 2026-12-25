// @test: elab
// @desc: a genvar with the same value twice ends the loop with one error and keeps the blocks before it; E-GENVAR-REPEAT
// @lrm: 27.4
// @top: top
// @expect: error
// @diag: E-GENVAR-REPEAT
module top (output logic y);
  for (genvar i = 0; i < 8; i = i * 2) begin : stuck
    wire w;
  end
  for (genvar i = 0; i < 4; i = (i + 1) % 3) begin : around
    wire w;
  end
  assign y = 1'b0;
endmodule
