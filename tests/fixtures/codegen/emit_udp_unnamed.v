// @test: codegen
// @desc: elaborated output keeps a primitive instance without a name, its strengths and its delays
// @lrm: VLX-EMIT, 29.3, 29.8
// @top: top
primitive mux2 (y, s, a, b);
  output y;
  input s, a, b;
  table
    0 1 ? : 1;
    0 0 ? : 0;
    1 ? 1 : 1;
    1 ? 0 : 0;
  endtable
endprimitive

module top (input s, a, b, output x, y, z);
  mux2 (x, s, a, b);
  mux2 (strong0, weak1) #(1, 2) (y, s, a, b), u_named (z, s, b, a);
endmodule
