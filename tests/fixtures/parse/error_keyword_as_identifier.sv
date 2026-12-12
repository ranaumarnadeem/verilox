// @test: parse
// @desc: a keyword used as a signal name is an error; cell, table and config are keywords too
// @lrm: VLX-RECOVERY, 5.6.2
// @expect: error
// @diag: E-EXPECTED-TOKEN
module m;
  logic cell;
  logic ok_name;
endmodule
