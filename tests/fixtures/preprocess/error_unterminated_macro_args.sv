// @test: preprocess
// @desc: end of file inside macro arguments is reported at the macro use
// @lrm: 22.5.1
// @expect: error
// @diag: E-MACRO-ARGS
`define F(a, b) a + b
module m;
  localparam int P = `F(1, 2
