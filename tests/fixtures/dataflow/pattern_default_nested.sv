// @test: dataflow
// @desc: a default item fills every element of a two-dimensional array and each member of its structs, in a reset and from a signal
// @lrm: VLX-DATAFLOW, 10.9.1, 10.9.2
// @top: top
module top (input logic clk, rst_n, input logic [2:0] a, output logic [2:0] y, z);
  typedef struct packed { logic v; logic [1:0] s; } e_t;
  e_t q [1:0][1:0];
  e_t n [1:0][1:0];
  assign n = '{default: a};
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) q <= '{default: '0};
    else q <= n;
  assign y = q[1][0];
  assign z = n[0][1];
endmodule
