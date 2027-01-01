// @test: codegen
// @desc: edges of a primitive stay one symbol
// @lrm: VLX-EMIT, 29.3.6, 29.6
// @top: top
primitive ff (q, c, d, n);
  output q;
  reg q;
  input c, d, n;
  table
    // c d n : q : q+
    (01) 0 ? : ? : 0;
    (01) 1 ? : ? : 1;
    (?0) ? ? : ? : -;
    ? (??) ? : ? : -;
    ? ? * : ? : x;
  endtable
endprimitive
module top (input c, d, n, output q);
  ff u (q, c, d, n);
endmodule
