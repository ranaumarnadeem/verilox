// @test: parse
// @desc: primitive instances without a name, with strengths and delays, several in one statement
// @lrm: 29.8
module m (input s, a, b, output w, x, y, z);
  mux2 (w, s, a, b);
  mux2 #3 (x, s, a, b), u_named (y, s, a, b);
  mux2 (strong0, weak1) #(1, 2) (z, s, a, b);
endmodule
primitive mux2 (y, s, a, b);
  output y;
  input s, a, b;
  table
    0 0 ? : 0;
    0 1 ? : 1;
    1 ? 0 : 0;
    1 ? 1 : 1;
  endtable
endprimitive
