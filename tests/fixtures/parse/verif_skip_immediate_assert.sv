// @test: parse
// @desc: immediate assertion inside always_comb is skipped, the assignment kept
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
module m (input logic [1:0] s, output logic y);
  always_comb begin
    y = s[0];
    assert (s != 2'b11) else $error("illegal select");
  end
endmodule
