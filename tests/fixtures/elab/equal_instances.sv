// @test: elab
// @desc: two equal pairs of equal instances keep their own paths and signals; names that reach into the last one resolve
// @lrm: 23.6, 27.4
// @top: top
module leaf (input logic [3:0] a, output logic [3:0] y);
  logic [3:0] n;
  assign n = ~a;
  assign y = n;
endmodule

module pair (input logic [3:0] a, output logic [3:0] y [2]);
  for (genvar i = 0; i < 2; i++) begin : g
    logic [3:0] t;
    leaf u (.a(a), .y(t));
    assign y[i] = t;
  end
endmodule

module top (input logic [3:0] a, output logic [3:0] y, z);
  logic [3:0] w0 [2], w1 [2];
  pair p0 (.a(a), .y(w0));
  pair p1 (.a(a), .y(w1));
  assign y = p1.g[1].t;
  assign z = p1.g[0].u.n ^ w0[0];
endmodule
