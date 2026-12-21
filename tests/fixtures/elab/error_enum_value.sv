// @test: elab
// @desc: a sized literal enum value whose size differs from the base type is an error even when the value fits; unsized and same-size values are not
// @lrm: 6.19
// @top: top
// @expect: error
// @diag: E-ENUM-VALUE
module top (output logic [2:0] y);
  enum logic [2:0] {G = 4'h2, L = 3'h3, M = 5} e;
  assign y = e;
endmodule
