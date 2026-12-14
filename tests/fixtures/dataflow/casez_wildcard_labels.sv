// @test: dataflow
// @desc: casez wildcard labels do not make the driven signal a tristate driver
// @lrm: VLX-DATAFLOW, 12.5.1
// @top: top
module top (input logic [3:0] req, output logic [1:0] grant);
  always_comb begin
    casez (req)
      4'b???1: grant = 2'd0;
      4'b??10: grant = 2'd1;
      4'b?100: grant = 2'd2;
      default: grant = 2'd3;
    endcase
  end
endmodule
