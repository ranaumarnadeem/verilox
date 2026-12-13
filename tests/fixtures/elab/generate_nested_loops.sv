// @test: elab
// @desc: a 2 x 3 nested generate loop creates scopes g[0].h[0] to g[1].h[2], each with its own t
// @lrm: 27.4
// @top: top
module top (input logic [5:0] a, output logic [5:0] y);
  for (genvar i = 0; i < 2; i++) begin : g
    for (genvar j = 0; j < 3; j++) begin : h
      logic t;
      assign t = a[i*3 + j];
      assign y[i*3 + j] = t;
    end
  end
endmodule
