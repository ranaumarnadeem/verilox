// @test: codegen
// @desc: elaborated output instantiates the specialization of each loop iteration, writes out implicit connections to signals of the block and paths into instances and instance arrays
// @lrm: VLX-EMIT, 23.3.2.3, 23.3.2.4, 23.3.3.5, 23.6, 27.4
// @top: top
module leaf #(parameter int K = 0) (input logic [1:0] t, input logic en, output logic [1:0] q);
  logic [1:0] n;
  assign n = t ^ 2'(K);
  assign q = en ? n : t;
endmodule

module mid (input logic [3:0] a, input logic en, output logic [3:0] y);
  for (genvar i = 0; i < 2; i++) begin : g
    logic [1:0] t, q;
    assign t = a[2*i+:2];
    leaf #(.K(i + 1)) u (.t, .en, .q);
    leaf v [0:0] (.*, .t(q), .q(y[2*i+:2]));
  end
endmodule

module top (input logic [3:0] a, input logic en, output logic [3:0] y, output logic [1:0] z);
  mid m (.*);
  assign z = m.g[1].u.n ^ m.g[0].v[0].n ^ m.g[1].t;
endmodule
