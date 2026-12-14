// @test: codegen
// @desc: blocking assignments in a combinational process read the value an earlier if or case left
// @lrm: VLX-RTLIL, 10.4.1, 12.4, 12.5
// @top: top
module top (
    input  logic [1:0] sel,
    input  logic [3:0] a,
    input  logic [3:0] b,
    output logic [3:0] y,
    output logic [3:0] z
);
  logic [3:0] t;
  always_comb begin
    t = a;
    if (sel[0]) t = b;
    case (sel)
      2'd2: t = t + 4'd1;
      2'd3: t[0] = 1'b0;
      default: ;
    endcase
    y = t;
    z = t ^ a;
  end
endmodule
