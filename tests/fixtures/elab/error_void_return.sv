// @test: elab
// @desc: a return with a value from a void function is an error, also when the function is never called; a bare return is not
// @lrm: 13.4.1
// @top: top
// @expect: error
// @diag: E-VOID-RETURN
module top (input int a, output int y);
  function void show(int x);
    if (x < 0) return;
    return x;
  endfunction
  function int twice(int x);
    return 2 * x;
  endfunction
  assign y = twice(a);
endmodule
