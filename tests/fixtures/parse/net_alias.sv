// @test: parse
// @desc: alias of two and three nets, with selects and concatenations
// @lrm: 10.11
module m (inout wire [7:0] a, b, inout wire [3:0] hi, lo);
  wire [7:0] c;
  alias a = b;
  alias {hi, lo} = c = b;
  alias a[3:0] = lo;
endmodule
