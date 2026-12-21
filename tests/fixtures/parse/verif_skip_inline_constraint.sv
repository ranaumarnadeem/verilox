// @test: parse
// @desc: inline constraints after randomize calls are skipped inside the expression
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
class txn;
  rand int data;
endclass

module m (input logic a, output logic y);
  txn t;
  int lim, ok;
  initial begin
    t = new;
    ok = t.randomize() with { data < lim; };
    ok = t.randomize() with (data) { data > 0; };
    ok = std::randomize(lim) with { lim < 10; };
  end
  assign y = a;
endmodule
