// @test: elab
// @desc: a localparam in a generate loop belongs to each block: g[0].t is 2 bits, g[1].t 3 bits, and the instance lists only N
// @lrm: 27.4, 6.20.4
// @top: top
module top #(parameter int N = 2) (input logic [5:0] a, output logic [5:0] y);
  for (genvar i = 0; i < N; i++) begin : g
    localparam int W = i + 2;
    logic [W-1:0] t;
    assign t = a[W-1:0];
  end
  assign y = {g[0].t, g[1].t, 1'b0};
endmodule
