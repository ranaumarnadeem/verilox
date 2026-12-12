// @test: parse
// @desc: .* connection with an explicit override
// @lrm: 23.3.2.4
module leaf (input logic clk, a, output logic y);
  always_ff @(posedge clk) y <= a;
endmodule

module m (input logic clk, a, b, output logic y);
  leaf u0 (.*, .a(b));
endmodule
