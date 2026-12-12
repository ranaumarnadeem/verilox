// @test: parse
// @desc: defparam with a hierarchical target
// @lrm: 23.10.1
module leaf;
  parameter W = 1;
endmodule

module top;
  leaf u0 ();
  defparam u0.W = 8;
endmodule
