// @test: parse
// @desc: combinational and sequential user-defined primitives
// @lrm: 29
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

primitive dff_p (q, clk, d);
  output q;
  reg q;
  input clk, d;
  table
    (01) 0 : ? : 0;
    (01) 1 : ? : 1;
    (0?) ? : ? : -;
    (?0) ? : ? : -;
    ?   (??) : ? : -;
  endtable
endprimitive
