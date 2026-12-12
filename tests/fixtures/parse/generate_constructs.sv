// @test: parse
// @desc: generate for with genvar, nested if-generate, case-generate, named blocks
// @lrm: 27.4, 27.5
module m #(parameter int N = 4, parameter bit USE_REG = 1) (
  input  logic         clk,
  input  logic [N-1:0] d,
  output logic [N-1:0] q
);
  for (genvar i = 0; i < N; i++) begin : g_bit
    if (USE_REG) begin : g_reg
      always_ff @(posedge clk) q[i] <= d[i];
    end else begin : g_wire
      assign q[i] = d[i];
    end
  end
  generate
    case (N)
      1:       begin : g_one end
      default: begin : g_many end
    endcase
  endgenerate
endmodule
