// @test: elab
// @desc: self_inst instantiates itself with no base case: an error; the bounded tree recursion is fine
// @lrm: VLX-ELAB
// @top: top
// @expect: error
// @diag: E-RECURSIVE-INST
module tree #(parameter int D = 2) (input logic a, output logic y);
  if (D > 0) begin : g
    tree #(.D(D - 1)) u (.a(a), .y(y));
  end else begin : g_leaf
    assign y = ~a;
  end
endmodule

module self_inst (input logic a, output logic y);
  self_inst u (.a(a), .y(y));
endmodule

module top (input logic a, output logic y0, y1);
  tree #(.D(3)) u_ok  (.a(a), .y(y0));
  self_inst     u_bad (.a(a), .y(y1));
endmodule
