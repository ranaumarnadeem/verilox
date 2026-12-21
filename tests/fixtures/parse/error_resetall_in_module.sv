// @test: parse
// @desc: `resetall inside a module is an error; before and between modules it is not
// @lrm: 22.3
// @expect: error
// @diag: E-RESETALL
`resetall
module m;
`resetall
  wire w;
endmodule
`resetall
module n;
endmodule
