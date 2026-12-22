// @test: elab
// @desc: a type name that nothing declares, in a typedef and in a declaration, and a forward typedef that is never completed are errors; a completed forward typedef is not
// @lrm: 6.18
// @top: top
// @expect: error
// @diag: E-UNKNOWN-TYPE
module top (input logic [3:0] a, output logic [3:0] y);
  typedef missing_t alias_t;
  typedef never_t;
  typedef later_t;
  typedef logic [3:0] later_t;
  other_t v;
  later_t w;
  assign w = a;
  assign y = w;
endmodule
