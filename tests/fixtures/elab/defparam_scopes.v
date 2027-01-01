// @test: elab
// @desc: a defparam reaches elements of arrays and generate loops, also from inside the loop by its name
// @expect: warning
// @diag: W-DEFPARAM
// @lrm: 23.10.1, 23.6
// @top: top
module leaf (input a);
  parameter N = 99;
endmodule
module mid #(parameter W = 1) (input [W-1:0] a);
  genvar i;
  leaf many [W-1:0] (.a(a));
  for (i = 0; i < W; i = i + 1) begin : g
    leaf u (.a(a[i]));
    leaf v (.a(a[i]));
    defparam g[i].v.N = 10 + i;
  end
endmodule
module top (input [1:0] a);
  localparam W = 2;
  mid m (.a(a));
  defparam top.m.W = W;
  defparam m.many[0].N = 5;
  defparam m.many[1].N = 5;
  defparam m.g[1].u.N = 7;
endmodule
