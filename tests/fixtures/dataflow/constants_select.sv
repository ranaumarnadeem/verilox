// @test: dataflow
// @desc: fixed inputs settle wildcard patterns and run-time indexes, and only the fixed bits of a driver lose their source
// @lrm: VLX-DATAFLOW, 11.4.6, 11.5.1, 12.5.1
// @top: top
// @expect: ok
// @constant: top.s=5
// @constant: top.i=2
// @constant: top.x[0]=1
module top (
  input logic [2:0] s, input logic [1:0] i, input logic [3:0] a, b, clocks,
  output logic [3:0] y, output logic z, w, output logic [3:0] x, output logic q
);
  logic [3:0] mem [4];
  logic picked;
  always_comb
    casez (s)
      3'b0??: y = 4'd0;
      3'b1?1: y = a;
      default: y = b;
    endcase
  always_comb for (int k = 0; k < 4; k++) mem[k] = a ^ 4'(k);
  assign z = mem[i][0];
  assign w = {b, a}[{i, 1'b1}];
  assign picked = clocks[i];
  assign x = a;
  always_ff @(posedge picked) q <= x[0];
endmodule
