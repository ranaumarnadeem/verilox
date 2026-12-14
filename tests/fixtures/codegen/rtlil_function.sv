// @test: codegen
// @desc: function calls become processes; a return skips the rest, and equal calls share one process
// @lrm: VLX-RTLIL, 13.4, 13.4.1
// @top: top
module top (
    input  logic [7:0] a,
    input  logic [7:0] b,
    input  logic [1:0] mode,
    output logic [7:0] y,
    output logic [7:0] z,
    output logic [3:0] n
);
  function automatic logic [7:0] pick(input logic [1:0] m, input logic [7:0] x, input logic [7:0] w);
    if (m == 2'd0) return x;
    if (m == 2'd1) return w;
    pick = x ^ w;
    if (m == 2'd3) pick = ~pick;
  endfunction

  function automatic logic [3:0] ones(input logic [7:0] v);
    ones = '0;
    for (int i = 0; i < 8; i = i + 1) ones = ones + v[i];
  endfunction

  assign y = pick(mode, a, b);
  always_comb z = pick(mode, b, a) + pick(mode, a, b);
  assign n = ones(a & b);
endmodule
