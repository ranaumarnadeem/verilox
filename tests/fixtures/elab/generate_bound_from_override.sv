// @test: elab
// @desc: the loop bound N comes from the override: u_def gets g[0..1], u_five gets g[0..4]
// @lrm: 27.4, 23.10.2
// @top: top
module rep #(parameter int N = 2) (input logic a, output logic [N-1:0] y);
  for (genvar i = 0; i < N; i++) begin : g
    assign y[i] = a;
  end
endmodule

module top (input logic a, output logic [1:0] y2, output logic [4:0] y5);
  rep          u_def  (.a(a), .y(y2));
  rep #(.N(5)) u_five (.a(a), .y(y5));
endmodule
