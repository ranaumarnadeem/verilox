// @test: codegen
// @desc: a reset compared with 0 stays a comparison of the reset alone, which Yosys recognizes
// @lrm: VLX-RTLIL, 9.4.2, 11.4.5
// @top: top
module top (input logic clk, rst_n, d, output logic q);
  always_ff @(posedge clk or negedge rst_n)
    if (rst_n == 0) q <= 1'b0;
    else q <= d;
endmodule
