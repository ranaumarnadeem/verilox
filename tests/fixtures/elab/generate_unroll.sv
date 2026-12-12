// @test: elab
// @desc: generate loop unrolls to g[0].even, g[1].odd, g[2].even
// @lrm: 27.4, 27.5
// @top: top
module top #(parameter int N = 3) (input logic [N-1:0] a, output logic [N-1:0] y);
  for (genvar i = 0; i < N; i++) begin : g
    if (i % 2 == 0) begin : even
      assign y[i] = a[i];
    end else begin : odd
      assign y[i] = ~a[i];
    end
  end
endmodule
