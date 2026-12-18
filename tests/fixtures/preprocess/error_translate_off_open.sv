// @test: preprocess
// @desc: a translate_off comment with no translate_on skips the rest of the file and is reported
// @lrm: VLX-TRANSLATE, 5.4
// @expect: error
// @diag: E-TRANSLATE-OFF
module m (input logic a, output logic y);
  assign y = a;
endmodule
// synthesis translate_off
module sim_only;
endmodule
