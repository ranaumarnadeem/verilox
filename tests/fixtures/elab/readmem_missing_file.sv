// @test: elab
// @desc: a memory file that cannot be read leaves the contents unknown with a warning
// @lrm: 21.4
// @top: top
// @expect: warning
// @diag: W-READMEM
module top (input logic [1:0] ad, output logic [7:0] q);
  logic [7:0] m [4];
  initial $readmemh("data/no_such_file.hex", m);
  assign q = m[ad];
endmodule
