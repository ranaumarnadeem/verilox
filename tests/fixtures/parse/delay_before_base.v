// @test: parse
// @desc: a delay in an assignment has no base, so the base after it starts the value
// @lrm: 9.4.5, 5.7.1
module m;
  reg [7:0] a, b, c;
  initial begin
    a = #1 'h5;
    b <= # 9_7 'D 3;
    c = #4 'd2 + a;
    a = #2 8'd3;
  end
endmodule
