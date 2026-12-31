// @test: dataflow
// @desc: a port has the name of another signal of the module, which its expression can contain
// @lrm: VLX-DATAFLOW, 23.2.2.1
// @top: top
module leaf (.b({a, b}), .q({q, s[0]}), s, .n(n[1:0]), .t({c, d}));
  parameter W = 2;
  input [3:0] a;
  input [W-1:0] b;
  input c, d;
  output reg [1:0] q;
  output [1:0] s;
  output [3:0] n;
  wire t;
  assign t = c & d;
  always_comb begin
    q = 2'd0;
    for (int i = 0; i < W; i++) q = q ^ {t, b[i]};
  end
  assign s = b + a[1:0];
  generate
    if (W > 1) begin : g
      wire b;
      assign b = a[1];
      assign n = {4{b}};
    end
  endgenerate
endmodule
module top (input [5:0] i, input [1:0] j, output [2:0] o, output [1:0] s, n, output [2:0] p);
  leaf u (.b(i), .q(o), .s(s), .n(n), .t(j));
  assign p = {u.b, ^u.g.b};
endmodule
