// @test: codegen
// @desc: inside with a signal in the set is an equality; all items compare at the widest operand
// @lrm: VLX-RTLIL, 11.4.13
// @top: top
module top (input logic [3:0] a, b, output logic y, z);
  assign y = a inside {b, 4'd3};
  assign z = (a + 4'd1) inside {8'd16, b};
endmodule
