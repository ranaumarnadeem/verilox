// @test: parse
// @desc: unique case with multi-item labels, priority casez with wildcards, inside
// @lrm: 12.5.3, 12.5.1, 11.4.13
module m (input logic [1:0] sel, input logic [3:0] a, output logic y, z, w);
  always_comb begin
    unique case (sel)
      2'd0:       y = a[0];
      2'd1:       y = a[1];
      2'd2, 2'd3: y = a[2];
    endcase
    priority casez (a)
      4'b1???: z = 1'b1;
      4'b01??: z = 1'b0;
      default: z = 1'bx;
    endcase
    w = sel inside {2'd0, [2'd2:2'd3]};
  end
endmodule
