// @test: preprocess
// @desc: a +define+ value wins and the source default under `ifndef is skipped
// @lrm: VLX-CLI, 22.5.1
// @define: W=16
`ifndef W
  `define W 8
`endif
module m (output logic [`W-1:0] y);
  assign y = '0;
endmodule
