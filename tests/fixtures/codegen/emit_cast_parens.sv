// @test: codegen
// @desc: normalized emitter keeps the parentheses around a cast's size and in tagged values and pattern conditions
// @lrm: VLX-EMIT, 6.24.1, 11.9, 12.6.2
module m #(parameter int A = 5, B = 2) (input logic [7:0] a, b, input logic c,
          output logic [7:0] sum, pick, output logic hit);
  typedef union tagged packed {logic [7:0] V; logic [7:0] U;} t_u;
  t_u u;
  assign sum = (A - B)'(a + b);
  assign pick = (A > B ? 3 : 4)'(a);
  assign u = c ? tagged V (a + b) : tagged U (~a);
  always_comb
    if (u matches tagged V .n &&& (n > 3 || c)) hit = 1;
    else hit = 0;
endmodule
