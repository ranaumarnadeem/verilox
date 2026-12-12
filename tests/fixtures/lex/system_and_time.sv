// @test: lex
// @desc: system identifiers, time literals and string escapes
// @lrm: 5.6.3, 5.8, 5.9, 22.7
`timescale 1ns/1ps
module m;
  localparam int W = $clog2(256);
  initial #10ns $display("w=%0d\tdone\n", W);
endmodule
