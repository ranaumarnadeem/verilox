// @test: parse
// @desc: automatic function with a loop and return, automatic task with output argument
// @lrm: 13.3, 13.4
module m (input logic [7:0] a, output logic [3:0] n);
  function automatic logic [3:0] popcount(input logic [7:0] v);
    logic [3:0] c = '0;
    for (int i = 0; i < 8; i++) c += v[i];
    return c;
  endfunction

  task automatic clear(output logic [3:0] x);
    x = '0;
  endtask

  always_comb n = popcount(a);
endmodule
