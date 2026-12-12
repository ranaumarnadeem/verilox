// @test: parse
// @desc: casex and casez with x, z and ? in items
// @lrm: 12.5.1
module m (input logic [3:0] a, output logic [1:0] y, z);
  always_comb begin
    casex (a)
      4'b1xxx: y = 2'd3;
      4'b01x?: y = 2'd2;
      default: y = 2'd0;
    endcase
    casez (a)
      4'b1zzz: z = 2'd3;
      4'b01??: z = 2'd2;
      default: z = 2'd0;
    endcase
  end
endmodule
