// @test: elab
// @desc: overriding type parameter T changes the port widths and W = $bits(T): 8, 16 and 32 bits
// @lrm: 6.20.3
// @top: top
typedef struct packed { logic [3:0] tag; logic [11:0] data; } pkt_t;

module stage #(parameter type T = logic [7:0]) (input T d, output T q);
  localparam int W = $bits(T);
  assign q = d;
endmodule

module top (
  input  logic [7:0] a, input  pkt_t b, input  int c,
  output logic [7:0] x, output pkt_t y, output int z
);
  stage                u_def (.d(a), .q(x));  // W = 8
  stage #(.T(pkt_t))   u_pkt (.d(b), .q(y));  // W = 16
  stage #(.T(int))     u_int (.d(c), .q(z));  // W = 32, signed
endmodule
