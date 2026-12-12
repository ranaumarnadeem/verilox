// @test: parse
// @desc: end of file inside a module is reported once at end of file
// @lrm: VLX-RECOVERY
// @expect: error
// @diag: E-EXPECTED-TOKEN
module m (input logic a, output logic y);
  assign y = a;
