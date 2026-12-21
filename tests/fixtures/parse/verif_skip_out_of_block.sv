// @test: parse
// @desc: a method and a constraint defined outside their class are skipped like the class
// @lrm: VLX-VERIF-SKIP
// @expect: warning
// @diag: W-VERIF-SKIP
class txn;
  int count;
  rand bit [7:0] data;
  extern function void bump(int n);
  extern constraint c_small;
endclass

function void txn::bump(int n);
  count += n;
endfunction

constraint txn::c_small { data < 8'd16; }

module m (input logic a, output logic y);
  assign y = a;
endmodule
