// @test: elab
// @desc: top_a and top_b are never instantiated and become the tops; mid and leaf do not
// @lrm: 23.3.1
// @top: auto
module leaf (input logic a, output logic y);
  assign y = ~a;
endmodule

module mid (input logic a, output logic y);
  leaf u (.a(a), .y(y));
endmodule

module top_a (input logic a, output logic y);
  mid u (.a(a), .y(y));
endmodule

module top_b (input logic a, output logic y);
  leaf u (.a(a), .y(y));
endmodule
