// @test: elab
// @desc: a generate loop that never ends is one error and none of its blocks are built, with an endless loop inside it, inside a finite loop or in several instances
// @lrm: 27.4
// @expect: error
// @diag: E-ELAB-LIMIT
// @top: top
module leaf #(parameter int P = 0) (output logic y);
  for (genvar i = 0; i >= 0; i++) begin : g
    logic t;
    assign t = P[0];
  end
  assign y = g[0].t;
endmodule

module top (output logic [3:0] y);
  for (genvar i = 0; i < 2; i++) begin : u
    leaf #(i) l (y[i]);
    logic t;
    for (genvar j = 0; j >= 0; j++) begin : v
      assign t = 1'b0;
    end
  end
  for (genvar i = 0; i >= 0; i++) begin : w
    for (genvar j = 0; j >= 0; j++) begin : x
    end
  end
endmodule
