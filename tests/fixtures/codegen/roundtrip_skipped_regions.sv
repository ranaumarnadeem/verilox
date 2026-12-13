// @test: codegen
// @desc: a skipped property and assertion, odd spacing and comments included, reprint verbatim between kept RTL
// @lrm: VLX-ROUNDTRIP, VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
module m (input logic clk, req, output logic gnt, ack);
  always_ff @(posedge clk) gnt <= req;

  property   p_handshake ;   // inside the skipped region
    @(posedge clk)  req |=>   gnt ;
  endproperty
  assert property ( p_handshake )  /* block comment */ ;

  assign ack = gnt;
endmodule
