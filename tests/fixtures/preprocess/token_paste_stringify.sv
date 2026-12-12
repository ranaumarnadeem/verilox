// @test: preprocess
// @desc: `` token pasting and `" stringification
// @lrm: 22.5.1
`define SIG(prefix, n) prefix``_``n
`define STR(x) `"x`"
module m;
  logic `SIG(data, 0);
  logic `SIG(data, 1);
  localparam string NAME = `STR(hello);
endmodule
