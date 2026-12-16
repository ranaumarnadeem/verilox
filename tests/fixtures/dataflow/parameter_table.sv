// @test: dataflow
// @desc: a run-time index into a parameter reads its value
// @lrm: VLX-DATAFLOW, 6.20, 11.5.1
// @top: top
module top (input logic [1:0] i, output logic [7:0] y, output logic b);
  localparam logic [7:0] TAB [4] = '{8'd1, 8'd2, 8'd4, 8'd8};
  localparam logic [3:0] MASK = 4'b0110;
  assign y = TAB[i];
  assign b = MASK[i];
endmodule
