// @test: elab
// @desc: .* binds a, b, cin and sum to same-named signals; u1's explicit .sum and .cin take precedence
// @lrm: 23.3.2.4
// @top: top
module adder (input logic [7:0] a, b, input logic cin, output logic [8:0] sum);
  assign sum = a + b + cin;
endmodule

module top (input logic [7:0] a, b, output logic [8:0] sum, sum2);
  logic cin;
  assign cin = 1'b0;
  adder u0 (.*);
  adder u1 (.*, .sum(sum2), .cin(1'b1));
endmodule
