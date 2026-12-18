// @test: preprocess
// @desc: text between translate_off and translate_on comments is skipped, in the forms slang reads by default
// @lrm: VLX-TRANSLATE, 5.4
module m (input logic a, output logic y, z, w);
  assign y = a;
  // synthesis translate_off
  initial $display("not read");
  // synthesis translate_on
  /* synopsys translate_off */
  assign z = 1'bx;
  /* synopsys translate_on */
  assign z = ~a;
  // pragma translate_off
  `define SKIPPED
  // pragma translate_on
`ifndef SKIPPED
  assign w = a;
`endif
  // xilinx translate_on
endmodule
