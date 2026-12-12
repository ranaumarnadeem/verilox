// @test: parse
// @desc: Verilog-2001 function with input declarations in the body
// @lrm: 13.4
module m (a, y);
  input  [7:0] a;
  output [7:0] y;
  function [7:0] reverse;
    input [7:0] v;
    integer i;
    begin
      for (i = 0; i < 8; i = i + 1)
        reverse[i] = v[7 - i];
    end
  endfunction
  assign y = reverse(a);
endmodule
