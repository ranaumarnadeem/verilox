// @test: dataflow
// @desc: inside and case compare every item at the widest operand, signed only when all are
// @lrm: VLX-DATAFLOW, 11.4.13, 12.5, 12.5.4
// @top: top
module top (
    input  logic [3:0]        a,
    input  logic signed [3:0] s,
    output logic              carry,
    output logic              negative,
    output logic              unsigned_set,
    output logic [1:0]        label
);
  assign carry = (a + 4'd1) inside {8'd16, a};
  assign negative = s inside {[-8 : -1]};
  assign unsigned_set = s inside {-1, a};
  always_comb
    case (a)
      '1: label = 2'd1;
      8'd15: label = 2'd2;
      default: label = 2'd0;
    endcase
endmodule
