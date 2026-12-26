// @test: dataflow
// @desc: a reset ends synchronously only when the whole chain has that reset, also through a port and an inverter, and a second reset crosses like the first
// @lrm: VLX-DATAFLOW, 9.4.2.2
// @top: top
// @expect: ok
module stage (input logic clk, rst, d, output logic q);
  always_ff @(posedge clk or posedge rst) if (rst) q <= 1'b0; else q <= d;
endmodule
module top (input logic ca, cb, por, d, output logic q, r, s);
  logic a, first, one;
  wire a_n = ~a;
  always_ff @(posedge ca) a <= d;
  stage u_first (.clk(cb), .rst(por), .d(1'b1), .q(first));
  stage u_q (.clk(cb), .rst(a), .d(first), .q(q));
  stage u_one (.clk(cb), .rst(a), .d(1'b1), .q(one));
  always_ff @(posedge cb or negedge a_n) if (!a_n) r <= 1'b0; else r <= one;
  always_ff @(posedge cb or posedge por or posedge a)
    if (por) s <= 1'b0; else if (a) s <= 1'b1; else s <= d;
endmodule
