// @test: dataflow
// @desc: case inside always_comb becomes a mux on sel with a default of 0
// @lrm: VLX-DATAFLOW, 12.5
// @top: top
module top (input logic [1:0] sel, input logic [7:0] a, b, c, output logic [7:0] y);
  always_comb begin
    y = '0;
    case (sel)
      2'd0: y = a;
      2'd1: y = b;
      2'd2: y = c;
      default: ;
    endcase
  end
endmodule
