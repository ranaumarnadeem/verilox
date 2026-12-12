// @test: preprocess
// @desc: invalid text in an inactive branch produces no diagnostics
// @lrm: 22.6
`ifdef NEVER_DEFINED
  this is not ) valid ( SystemVerilog at all ;;; ]]
  `UNDEFINED_MACRO_IS_FINE_HERE
`endif
module m;
endmodule
