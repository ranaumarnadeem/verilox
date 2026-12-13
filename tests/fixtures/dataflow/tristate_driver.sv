// @test: dataflow
// @desc: pad has one tristate driver: d when oe is high, 'z otherwise
// @lrm: VLX-DATAFLOW
// @top: top
module top (input logic oe, d, output wire pad);
  assign pad = oe ? d : 'z;
endmodule
