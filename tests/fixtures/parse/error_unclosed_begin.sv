// @test: parse
// @desc: begin without end is reported at endmodule, not at end of file
// @lrm: VLX-RECOVERY
// @expect: error
// @diag: E-EXPECTED-TOKEN
module m (input logic a, output logic y);
  always_comb begin
    y = a;
endmodule
