// @test: parse
// @desc: dotted hierarchical names in expressions
// @lrm: 23.6
module leaf;
  logic sig;
endmodule

module m (output logic y);
  leaf u0 ();
  assign y = u0.sig;
  assign m.u0.sig = 1'b1;
endmodule
