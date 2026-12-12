// @test: parse
// @desc: property declaration and concurrent assertions inside RTL are skipped, RTL kept
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
module m (input logic clk, rst_n, req, output logic gnt);
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) gnt <= 1'b0;
    else        gnt <= req;

  property p_req_gnt;
    @(posedge clk) disable iff (!rst_n) req |=> gnt;
  endproperty
  assert property (p_req_gnt);
  cover property (@(posedge clk) req && gnt);
endmodule
