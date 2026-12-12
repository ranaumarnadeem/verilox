// @test: lex
// @desc: apostrophe in literals, unbased fills, casts and assignment patterns
// @lrm: 5.7.1, 6.24, 10.9
typedef struct packed { logic [3:0] a; logic [3:0] b; } s_t;
module m (input logic [7:0] x, output int i, output s_t s, output logic [7:0] y);
  assign i = int'(x);
  assign s = '{a: 4'hF, default: '0};
  assign y = 8'(signed'(x[3:0]));
endmodule
