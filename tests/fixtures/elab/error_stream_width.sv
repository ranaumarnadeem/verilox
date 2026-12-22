// @test: elab
// @desc: a stream wider than the variable it is assigned to is an error, in an initializer, a continuous and a procedural assignment; a stream that fits is not
// @lrm: 11.4.14.3
// @top: top
// @expect: error
// @diag: E-STREAM-WIDTH
module top (input logic [7:0] a, input logic [7:0] b, output logic [15:0] y, output logic [7:0] z);
  logic [7:0] init = {<<{a, b}};
  logic [7:0] narrow;
  assign z = {<<4{a, b}};
  always_comb narrow = {>>{a, b}};
  assign y = {<<8{a, b}};
endmodule
