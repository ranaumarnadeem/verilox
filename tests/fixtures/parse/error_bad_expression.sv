// @test: parse
// @desc: missing operand is reported and the next assign still parses
// @lrm: VLX-RECOVERY
// @expect: error
// @diag: E-EXPECTED-TOKEN
module m (input logic a, b, output logic y, z);
  assign y = a + ;
  assign z = a & b;
endmodule
