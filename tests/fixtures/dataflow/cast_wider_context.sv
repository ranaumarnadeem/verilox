// @test: dataflow
// @desc: a cast keeps its operand to itself in a wider expression, also in a comparison and a compound assignment
// @lrm: VLX-DATAFLOW, 6.24.1, 11.6.1, 11.4.1
// @top: top
module top (
    input  logic [7:0]        a,
    input  logic [7:0]        b,
    input  logic signed [7:0] s,
    output logic [15:0]       no_carry,
    output logic [15:0]       same_sign,
    output logic [15:0]       arithmetic,
    output logic              wrapped,
    output logic [7:0]        same_width,
    output logic [7:0]        ratio
);
  assign no_carry = 8'(a + b);
  assign same_sign = unsigned'(a - b);
  assign arithmetic = 8'(s >>> 1) + a;
  assign wrapped = 8'(a + b) < {1'b0, a};
  assign same_width = 8'(a + b) ^ b;
  always_comb begin
    ratio = a;
    ratio /= {b, 8'd1};
  end
endmodule
