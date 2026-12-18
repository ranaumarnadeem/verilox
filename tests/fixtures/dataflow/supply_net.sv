// @test: dataflow
// @desc: supply0 and supply1 nets are constants
// @lrm: VLX-DATAFLOW, 6.7
// @top: top
module top (input logic a, output logic [2:0] y);
  supply1 vdd;
  supply0 vss;
  assign y = {vdd, vss, a};
endmodule
