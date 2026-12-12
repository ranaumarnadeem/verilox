// @test: parse
// @desc: checker declaration is skipped
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
checker req_ack (logic clk, req, ack);
  assert property (@(posedge clk) req |-> ##[1:3] ack);
endchecker

module m (input logic a, output logic y);
  assign y = a;
endmodule
