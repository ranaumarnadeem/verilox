// @test: codegen
// @desc: a cast in a wider expression is evaluated at its own width, so the carry is cut off
// @lrm: VLX-RTLIL, 6.24.1, 11.6.1
// @top: top
module top (
    input  logic [7:0]        a,
    input  logic [7:0]        b,
    input  logic signed [7:0] s,
    output logic [15:0]       y,
    output logic [15:0]       z
);
  assign y = 8'(a + b);
  assign z = 8'(s >>> 1) + a;
endmodule
