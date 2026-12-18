// @test: elab
// @desc: a constant function that calls itself; Factorial=120 Levels=4
// @lrm: 13.4.2, 13.4.3
// @top: top
module top;
  function automatic int factorial(input int n);
    if (n <= 1) return 1;
    return n * factorial(n - 1);
  endfunction
  function automatic int levels(input int n);
    levels = n <= 1 ? 0 : 1 + levels((n + 1) / 2);
  endfunction
  localparam int Factorial = factorial(5);
  localparam int Levels = levels(13);
endmodule
