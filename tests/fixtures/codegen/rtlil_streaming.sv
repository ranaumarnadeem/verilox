// @test: codegen
// @desc: a streaming concatenation as a value: slices from the right for <<, left-aligned in a wider target
// @lrm: VLX-RTLIL, 11.4.14
// @top: top
module top (input logic [6:0] b, input logic [1:0] c, input logic [5:0] d, output logic [9:0] w1, w2, output logic [6:0] r3, output logic [7:0] cat);
  assign w1 = {<<3{b}};
  assign w2 = {>>{b}};
  assign r3 = {<<3{b}};
  assign cat = {<<4{c, d}};
endmodule
