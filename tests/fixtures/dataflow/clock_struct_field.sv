// @test: dataflow
// @desc: a clock and a reset that are fields of one struct
// @lrm: VLX-DATAFLOW, 7.2, 9.4.2
// @top: top
typedef struct packed {
  logic clk;
  logic rst_n;
} clkrst_t;

module top (input clkrst_t cr, input logic d, output logic q);
  always_ff @(posedge cr.clk or negedge cr.rst_n)
    if (!cr.rst_n) q <= 1'b0;
    else q <= d;
endmodule
