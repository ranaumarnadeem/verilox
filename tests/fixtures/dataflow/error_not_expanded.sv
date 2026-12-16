// @test: dataflow
// @desc: dataflow of a design whose instances are not expanded is refused
// @lrm: VLX-DATAFLOW
// @top: top
// @unexpanded
// @expect: error
// @diag: E-NOT-EXPANDED
module inv (input logic a, output logic y);
  assign y = ~a;
endmodule

module top (input logic a, output logic y);
  inv u (.a(a), .y(y));
endmodule
