// @test: parse
// @desc: left and right streaming operators with slice sizes
// @lrm: 11.4.14
module m (input logic [31:0] a, output logic [31:0] y0, y1, y2);
  assign y0 = {<<{a}};
  assign y1 = {<<8{a}};
  assign y2 = {>>{a}};
endmodule
