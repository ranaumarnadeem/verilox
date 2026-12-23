// @test: codegen
// @desc: elaborated output keeps the parentheses of a unary operator applied to another one and writes a select of a genvar as a select of a concatenation
// @lrm: VLX-EMIT, 11.4, 27.4
// @top: top
module top (input logic [3:0] a, b, output logic [3:0] y, output logic [1:0] z);
  assign y[0] = ~(|a);
  assign y[1] = !(&b);
  assign y[2] = |(~a);
  assign y[3] = a[0] & ~(^b);
  for (genvar i = 0; i < 2; i++) begin : g
    assign z[i] = i[0:0] == a[i];
  end
endmodule
