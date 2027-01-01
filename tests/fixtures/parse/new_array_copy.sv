// @test: parse
// @desc: new[n](a) makes a dynamic array that starts with the elements of a
// @lrm: 7.5.1
module m;
  int a[], b[] = new[4]('{0, 1, 2, 3});
  function automatic int twice(int n);
    return 2 * n;
  endfunction
  initial begin
    a = new[twice(2)](b);
    a = new[8];
  end
endmodule
