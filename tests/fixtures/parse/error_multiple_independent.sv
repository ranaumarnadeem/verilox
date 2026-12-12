// @test: parse
// @desc: three errors in three modules are each reported once, without cascades
// @lrm: VLX-RECOVERY
// @expect: error
// @diag: E-EXPECTED-TOKEN
module a (input logic x, output logic y);
  assign y = x
endmodule

module b (input logic x, output logic y);
  assign y = (x;
endmodule

module c (input logic x, output logic y);
  assign = x;
endmodule

module ok (input logic x, output logic y);
  assign y = x;
endmodule
