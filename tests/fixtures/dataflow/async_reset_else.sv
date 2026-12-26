// @test: dataflow
// @desc: an asynchronous reset tested for its inactive level, with the reset value in the else branch, also below a set
// @lrm: VLX-DATAFLOW, 9.4.2
// @top: top
module top (
  input  logic clk, rst_n, set, d,
  output logic q, p
);
  always_ff @(posedge clk or negedge rst_n)
    if (rst_n) q <= d;
    else q <= 1'b0;
  always_ff @(posedge clk or negedge rst_n or posedge set)
    if (set) p <= 1'b1;
    else if (rst_n) p <= d;
    else p <= 1'b0;
endmodule
