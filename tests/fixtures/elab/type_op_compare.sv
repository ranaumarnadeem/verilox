// @test: elab
// @desc: type(...) of a data type, a type parameter and an expression; ==, !=, ===, !== fold to matching or not, typedef names and reg do not matter
// @lrm: 6.23, 6.22.1
// @top: top
typedef logic [11:0] word_t;

module top #(parameter type T = type(logic [11:0])) (input logic [3:0] v, output int y);
  localparam int W = $bits(T);
  localparam int SAME = type(T) == type(logic [11:0]);
  localparam int WIDER = type(T) == type(logic [12:0]);
  localparam int ALIAS = type(T) === type(word_t);
  localparam int REG = type(reg [11:0]) == type(T);
  localparam int DIFF = type(T) != type(bit [11:0]);
  localparam int EXPR = type(v) !== type(logic [3:0]);
  assign y = W + SAME + WIDER + ALIAS + REG + DIFF + EXPR + int'(v);
endmodule
