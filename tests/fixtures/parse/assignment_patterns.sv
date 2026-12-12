// @test: parse
// @desc: positional, named, default and nested assignment patterns
// @lrm: 10.9
typedef struct packed { logic [3:0] a; logic [3:0] b; } pair_t;
module m (output pair_t p, q, output logic [7:0] arr [3]);
  assign p   = '{4'h1, 4'h2};
  assign q   = '{b: 4'h3, default: '0};
  assign arr = '{default: 8'hFF};
endmodule
