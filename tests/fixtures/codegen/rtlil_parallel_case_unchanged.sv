// @test: codegen
// @desc: where unique case items overlap, bits that no matching item writes keep their value
// @lrm: VLX-RTLIL, 12.5.3
// @top: top
module top (input logic a, b, input logic [3:0] d, s, output logic [3:0] y);
  always_comb begin
    y = s;
    unique case (1'b1)
      a: begin
        if (d[0]) y[0] = d[1];
      end
      b: y[1] = d[2];
      default: ;
    endcase
  end
endmodule
