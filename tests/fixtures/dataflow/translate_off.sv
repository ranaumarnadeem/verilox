// @test: dataflow
// @desc: an instance and an assignment between translate_off and translate_on comments are not part of the design
// @lrm: VLX-DATAFLOW, VLX-TRANSLATE
// @top: top
module model (input logic i, output logic o);
  assign o = ~i;
endmodule

module top (input logic a, output logic y);
  // synthesis translate_off
  model u (.i(a), .o(y));
  // synthesis translate_on
  assign y = a;
endmodule
