// @test: dataflow
// @desc: case labels are compared at the width of the widest, with their sign when all are signed; patterns of one item that overlap are not W-CASE-COVERED
// @lrm: VLX-DATAFLOW, 12.5, 12.5.1
// @top: top
// @expect: warning
// @diag: W-CASE-COVERED
module top (
  input logic [3:0] s, input logic signed [3:0] t, input logic a, b, c,
  output logic x, y, z
);
  always_comb
    case (s)
      3'd1: x = a;
      1: x = b;
      default: x = c;
    endcase
  always_comb
    case (t)
      2'sb11: y = a;
      4'sb1111: y = b;
      4'sd3: y = c;
      default: y = 1'b0;
    endcase
  always_comb
    casez (s)
      4'b1???, 4'b11??: z = a;
      4'b01??: z = b;
      default: z = c;
    endcase
endmodule
