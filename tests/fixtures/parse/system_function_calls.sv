// @test: parse
// @desc: constant system functions in parameters and expressions
// @lrm: 20.6, 20.8
typedef struct packed { logic [2:0] a; logic [4:0] b; } s_t;
module m #(parameter int N = 100) (input logic [7:0] x, output logic signed [8:0] y);
  localparam int W = $clog2(N);
  localparam int B = $bits(s_t);
  assign y = $signed({1'b0, x}) + $bits(x);
endmodule
