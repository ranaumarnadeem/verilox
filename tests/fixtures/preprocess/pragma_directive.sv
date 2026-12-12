// @test: preprocess
// @desc: an unknown `pragma is ignored with a note
// @lrm: 22.11
// @diag: N-PRAGMA-UNKNOWN
`pragma verilox_unknown_pragma value
module m;
endmodule
