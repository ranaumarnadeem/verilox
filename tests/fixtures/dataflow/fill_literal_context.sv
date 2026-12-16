// @test: dataflow
// @desc: '1 and '0 take the width of their context, not one bit
// @lrm: VLX-DATAFLOW, 5.7.1, 11.6.1
// @top: top
module top (input logic [3:0] a, input logic s, output logic full, output logic [3:0] y0, y1, y2);
  assign full = a == '1;
  assign y0 = s ? '1 : a;
  assign y1 = a ^ '1;
  assign y2 = '1 << a;
endmodule
