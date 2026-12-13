// @test: elab
// @desc: an instance array over 65536 elements is an error and none of its instances are built
// @lrm: 23.3.3
// @expect: error
// @diag: E-ELAB-LIMIT
// @top: top
module leaf (input logic a, output logic y);
  assign y = a;
endmodule

module top (input logic a, output logic y);
  leaf u [0:199999] (.a(a), .y());
  assign y = a;
endmodule
