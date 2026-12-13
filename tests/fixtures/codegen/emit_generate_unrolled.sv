// @test: codegen
// @desc: elaborated emit flattens loop generate g into three plain assigns, y[0] to y[2], with no generate left
// @lrm: VLX-EMIT, 27.4
// @top: m
module m #(parameter int N = 3) (input logic [N-1:0] a, output logic [N-1:0] y);
  for (genvar i = 0; i < N; i++) begin : g
    assign y[i] = ~a[i];
  end
endmodule
