// @test: parse
// @desc: a keyword used as a signal name is an error; cell is a configuration keyword
// @lrm: VLX-RECOVERY, 5.6.2
// @expect: error
// @diag: E-EXPECTED-TOKEN
module m;
  logic cell;
  logic ok_name;
endmodule
