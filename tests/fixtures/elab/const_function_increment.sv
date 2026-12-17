// @test: elab
// @desc: a constant function increments variables inside conditions and other expressions; A=96 B=34012
// @lrm: 13.4.3, 11.4.2
// @top: top
module top;
  function automatic int count(input int n);
    int i;
    i = n;
    count = 0;
    while (i-- > 0) count = count * 2 + i;
    count += 100 * (i + 2) - 14;
  endfunction
  function automatic int mixed();
    int i, k;
    i = 0;
    k = i++;
    k = k * 10 + i++;
    if (i++ == 2) k = k + 1000 * i;
    case (i++)
      3: k = k + 7750 * i;
      default: k = 0;
    endcase
    return k + 11;
  endfunction
  localparam int A = count(3);
  localparam int B = mixed();
endmodule
