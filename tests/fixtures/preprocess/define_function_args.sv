// @test: preprocess
// @desc: function-like macros with a default argument and nested parentheses
// @lrm: 22.5.1
`define REG(name, width = 1) logic [width-1:0] name;
`define MAX(a, b) ((a) > (b) ? (a) : (b))
module m;
  `REG(q)
  `REG(data, 16)
  localparam int P = `MAX((3), 5);
endmodule
