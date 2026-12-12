// @test: parse
// @desc: recovery after a missing semicolon; module b must still appear in the tree
// @lrm: VLX-RECOVERY
// @expect: error
// @diag: E-EXPECTED-TOKEN
module a (input logic x, output logic y);
  assign y = x
endmodule

module b (input logic x, output logic y);
  assign y = ~x;
endmodule
