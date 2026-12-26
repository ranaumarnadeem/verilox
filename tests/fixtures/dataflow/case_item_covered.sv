// @test: dataflow
// @desc: case items an earlier item covers, equal or through wildcards, are W-CASE-COVERED; overlapping patterns are not
// @lrm: VLX-DATAFLOW, 12.5, 12.5.1
// @top: top
// @expect: warning
// @diag: W-CASE-COVERED
module top (input logic [1:0] s, input logic a, b, c, output logic w, x, y, z);
  localparam logic [1:0] LAST = 2'd2;
  always_comb
    case (s)
      2'b00: w = a;
      2'b01, 2'b00: w = b;
      LAST: w = c;
      2'b10: w = 1'b1;
      default: w = 1'b0;
    endcase
  always_comb
    casez (s)
      2'b1?: x = a;
      2'b10: x = b;
      2'b?1: x = c;
      default: x = 1'b0;
    endcase
  always_comb
    casex (s)
      2'bx0: y = a;
      2'b1z: y = b;
      default: y = c;
    endcase
  always_comb
    case (s) inside
      2'b?1: z = a;
      2'b11: z = b;
      default: z = c;
    endcase
endmodule
