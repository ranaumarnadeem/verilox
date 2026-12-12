// @test: parse
// @desc: several instances in one instantiation statement
// @lrm: 23.3
module leaf (input logic a, output logic y);
  assign y = ~a;
endmodule

module m (input logic a, b, output logic y, z);
  leaf u0 (.a(a), .y(y)), u1 (.a(b), .y(z));
endmodule
