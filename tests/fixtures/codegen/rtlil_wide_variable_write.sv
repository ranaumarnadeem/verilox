// @test: codegen
// @desc: a write at a run-time position in a very wide signal moves a mask and the value to that position
// @lrm: VLX-RTLIL, 11.5.1
// @top: top
module top (input logic [16383:0] base, input logic [13:0] ad, input logic [2:0] d,
            input logic signed [6:0] kk, output logic [16383:0] y);
  always_comb begin
    y = base;
    y[ad] = d[0];
    y[kk * 3 + 100 +: 2] = d[2:1];
  end
endmodule
