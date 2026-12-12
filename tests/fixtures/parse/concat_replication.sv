// @test: parse
// @desc: nested concatenation and replication
// @lrm: 11.4.12
module m (input logic [3:0] a, b, input logic c, output logic [15:0] y);
  assign y = {a, {2{b[1:0]}}, {4{c}}, {{1'b0, c}, 2'b11}};
endmodule
