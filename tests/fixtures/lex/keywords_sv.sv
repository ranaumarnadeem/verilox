// @test: lex
// @desc: SystemVerilog keywords lex as keywords under the default keyword set
// @lrm: 5.6.2
module m (input logic clk, input bit [1:0] s, output int unsigned n);
  always_ff @(posedge clk)
    unique case (s)
      2'd0:    n <= 0;
      default: n <= n + 1;
    endcase
endmodule
