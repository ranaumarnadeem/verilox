// @test: elab
// @desc: a zero replication inside a concatenation adds no bits, so the concatenation keeps the width and value of its other operands
// @lrm: 11.4.12.1
// @top: top
module top #(parameter int N = 0) (
  input  logic [7:0] a,
  output logic [7:0] y,
  output logic [8:0] z
);
  localparam logic [7:0] P = {8'hA5, {N{1'b1}}};
  localparam int W = $bits({8'hA5, {N{1'b1}}});
  assign y = P;
  assign z = {a, {N{1'b1}}, 1'b0};
endmodule
