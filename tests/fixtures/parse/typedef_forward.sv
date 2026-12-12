// @test: parse
// @desc: forward typedef followed by the full definition
// @lrm: 6.18
typedef struct node_t;
typedef struct packed { logic [3:0] v; } node_t;
module m (input node_t n, output logic [3:0] v);
  assign v = n.v;
endmodule
