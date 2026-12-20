// @test: dataflow
// @desc: array reduction methods combine the elements at the width of an element, also on a constant array
// @lrm: VLX-DATAFLOW, 7.12.3
// @top: top
module top (input logic [3:0] a [3], output logic [3:0] s, p, x, o, n, output logic [7:0] w);
  localparam logic [3:0] P [3] = '{4'd1, 4'd2, 4'd3};
  assign s = a.sum();
  assign p = a.product();
  assign x = a.xor();
  assign o = a.or();
  assign n = a.and();
  assign w = a.sum() + P.sum();
endmodule
