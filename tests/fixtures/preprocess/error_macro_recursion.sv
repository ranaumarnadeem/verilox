// @test: preprocess
// @desc: a macro that expands to itself is detected instead of looping
// @lrm: 22.5.1
// @expect: error
// @diag: E-MACRO-RECURSION
`define LOOP `LOOP + 1
module m;
  localparam int P = `LOOP;
endmodule
