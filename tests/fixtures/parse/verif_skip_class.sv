// @test: parse
// @desc: a class with rand fields and a constraint is skipped as a region; the module still parses
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
class txn;
  rand bit [7:0] data;
  constraint c_small { data < 8'd16; }
endclass

module m (input logic a, output logic y);
  assign y = a;
endmodule
