// @test: elab
// @desc: an undeclared name in a port connection creates an implicit 1-bit wire
// @lrm: 6.10
// @top: top
// @diag: N-IMPLICIT-NET
module leaf (input a, output y);
  assign y = a;
endmodule

module top (input a, output y);
  leaf u0 (.a(a),   .y(mid));
  leaf u1 (.a(mid), .y(y));
endmodule
