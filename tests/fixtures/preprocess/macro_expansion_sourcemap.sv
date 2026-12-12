// @test: preprocess
// @desc: every expanded token maps to its definition line and to the use site
// @lrm: VLX-DIAG, 22.5.1
`define INNER(x) (x + 1)
`define OUTER(y) `INNER(y) * 2
module m;
  localparam int P = `OUTER(3);
endmodule
