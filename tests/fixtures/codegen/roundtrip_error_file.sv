// @test: codegen
// @desc: a file with an unclosed parenthesis still reprints byte for byte, the module after the error included
// @lrm: VLX-ROUNDTRIP, VLX-RECOVERY
// @expect: error
// @diag: E-EXPECTED-TOKEN
module a (input logic x, z, output logic y);
  assign y = (x & z;
endmodule

module b (input logic x, output logic y);
  assign y = ~x;
endmodule
