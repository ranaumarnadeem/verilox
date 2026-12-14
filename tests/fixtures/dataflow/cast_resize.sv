// @test: dataflow
// @desc: size casts cut low bits or extend like an assignment, keeping the carry
// @lrm: VLX-DATAFLOW, 6.24.1, 11.8.2
// @top: top
module top (
    input  logic [7:0]        a,
    input  logic [7:0]        b,
    input  logic signed [3:0] s,
    output logic [3:0]        low_sum,
    output logic [8:0]        sum_with_carry,
    output logic [7:0]        sign_extended,
    output logic [7:0]        zero_extended,
    output logic [9:0]        inverted
);
  assign low_sum = 4'(a + b);
  assign sum_with_carry = 9'(a + b);
  assign sign_extended = 8'(s);
  assign zero_extended = 8'(a[3:0]);
  assign inverted = 10'(~a);
endmodule
