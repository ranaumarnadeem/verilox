// @test: parse
// @desc: a config block is kept as text and noted once
// @lrm: 33.4
// @diag: N-NONSYNTH
module top;
endmodule

config first;
  design work.top;
  default liblist work gates;
  instance top.u use lib.cell_a;
endconfig

config second;
  design work.top;
endconfig
