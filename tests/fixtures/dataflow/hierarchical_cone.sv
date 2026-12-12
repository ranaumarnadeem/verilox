// @test: dataflow
// @desc: fan-in cone of y crosses instance u0 and is {a, b}
// @lrm: VLX-DATAFLOW, 23.3
// @top: top
module inv (input logic a, output logic y);
  assign y = ~a;
endmodule

module top (input logic a, b, output logic y);
  logic n;
  inv u0 (.a(a), .y(n));
  assign y = n & b;
endmodule
