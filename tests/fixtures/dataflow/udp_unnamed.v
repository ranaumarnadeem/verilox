// @test: dataflow
// @desc: a primitive instance without a name drives its output like a named one
// @lrm: VLX-DATAFLOW, 29.8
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

module top (input s, a, b, output x, y);
  mux2 (x, s, a, b);
  mux2 u_named (y, s, b, a);
endmodule
