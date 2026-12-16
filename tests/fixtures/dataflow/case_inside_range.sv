// @test: dataflow
// @desc: case inside with range labels compares with both bounds
// @lrm: VLX-DATAFLOW, 12.5.4, 11.4.13
// @top: top
module top (input logic [3:0] op, output logic y);
  always_comb
    case (op) inside
      [2:4], 9: y = 1'b1;
      default:  y = 1'b0;
    endcase
endmodule
