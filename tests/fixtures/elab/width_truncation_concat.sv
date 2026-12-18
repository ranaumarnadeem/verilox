// @test: elab
// @desc: an assignment to a concatenation narrower than its value truncates; W-WIDTH-TRUNC
// @lrm: VLX-LINT, 11.6, 11.4.12
// @expect: warning
// @diag: W-WIDTH-TRUNC
// @top: top
module top (input logic [7:0] a, b, output logic carry, output logic [7:0] sum, output logic [2:0] hi, lo);
  assign {carry, sum} = a + b;
  assign {hi, lo} = a;
endmodule
