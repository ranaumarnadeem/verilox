// @test: parse
// @desc: case inside with values, ranges and wildcards
// @lrm: 12.5.4
module m (input logic [7:0] a, output logic [1:0] y);
  always_comb
    case (a) inside
      8'd0, 8'd1:        y = 2'd0;
      [8'd2:8'd15]:      y = 2'd1;
      8'b1???_????:      y = 2'd2;
      default:           y = 2'd3;
    endcase
endmodule
