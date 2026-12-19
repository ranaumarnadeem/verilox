// @test: codegen
// @desc: a recursive task is kept with its body and expanded until constant arguments end it, its outputs written back
// @lrm: VLX-RTLIL, 13.3, 13.4.2
// @top: top
module top (input logic [2:0] a, input logic [7:0] b, output logic [7:0] y, output logic [3:0] z);
  task automatic acc(input logic [2:0] n, input logic [7:0] v, output logic [7:0] s,
                     inout logic [3:0] c);
    if (n == 0) s = v;
    else begin
      acc(n >> 1, v + 8'd3, s, c);
      c = c + 1;
    end
  endtask
  always_comb begin
    z = 4'd1;
    acc(a, b, y, z);
  end
endmodule
