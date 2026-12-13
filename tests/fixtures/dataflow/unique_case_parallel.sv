// @test: dataflow
// @desc: unique case on sel is marked parallel: y is a parallel mux of a, b, c, not a priority chain
// @lrm: VLX-DATAFLOW, 12.5.3
// @top: top
module top (input logic [1:0] sel, input logic a, b, c, output logic y);
  always_comb begin
    y = 1'b0;
    unique case (sel)
      2'd0: y = a;
      2'd1: y = b;
      2'd2: y = c;
    endcase
  end
endmodule
