// @test: dataflow
// @desc: a let stands for its expression with the actuals in place of the formals, at the width of the context
// @lrm: VLX-DATAFLOW, 11.12
// @top: top
package lp;
  let twice(x) = x + x;
endpackage
module top import lp::*; (input logic [7:0] a, b, input logic [3:0] c, output logic [8:0] s, output logic [7:0] m, t, d, output logic [9:0] n, output logic [7:0] u);
  let add(x, y) = x + y;
  let pick(x, y = 8'h0f) = x & y;
  let both = a & b;
  let sum3(x, y, z) = add(x, y) + z;
  localparam int K = add(3, 4);
  assign s = add(a, b);
  assign m = pick(a);
  assign t = pick(.y(b), .x(a));
  assign d = both;
  assign n = sum3(a, b, c);
  assign u = twice(a) + K;
endmodule
