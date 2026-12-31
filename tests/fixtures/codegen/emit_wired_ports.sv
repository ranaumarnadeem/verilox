// @test: codegen
// @desc: elaborated output keeps wand and wor ports
// @lrm: VLX-EMIT, 6.6.3, 23.2.2.3
// @top: top
module leaf (input a, b, output wand n, output wor logic [1:0] o, inout wor p);
  assign n = a, n = b;
  assign o = {a, b}, o = {b, 1'b0};
  assign p = a;
endmodule
module old (a, b, y);
  input a, b;
  output y;
  wor y;
  assign y = a, y = b;
endmodule
module top (input a, b, output y, output [1:0] o, inout p, output z);
  leaf u (.a, .b, .n(y), .o, .p);
  old v (a, b, z);
endmodule
