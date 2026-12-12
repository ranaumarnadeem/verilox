// @test: parse
// @desc: genvar declared before the loop, Verilog-2005 style
// @lrm: 27.4
module m (a, y);
  input  [3:0] a;
  output [3:0] y;
  genvar i;
  generate
    for (i = 0; i < 4; i = i + 1) begin : g
      assign y[i] = ~a[i];
    end
  endgenerate
endmodule
