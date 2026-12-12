// @test: parse
// @desc: unnamed generate blocks in if and loop constructs
// @lrm: 27.5, 27.6
module m #(parameter bit EN = 1) (input logic a, output logic y);
  if (EN) begin
    assign y = a;
  end else begin
    assign y = 1'b0;
  end
  for (genvar i = 0; i < 2; i++) begin
    logic t;
  end
endmodule
