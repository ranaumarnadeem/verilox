// @test: codegen
// @desc: a loop whose iterations are not known has no RTLIL form; E-RTLIL-UNSUPPORTED
// @lrm: VLX-RTLIL, 12.7.2
// @top: top
// @expect: error
// @diag: E-RTLIL-UNSUPPORTED
module top (input logic [1:0] n, input logic [3:0] a, output logic [3:0] y);
  always_comb begin
    y = a;
    repeat (n) y = y << 1;
  end
endmodule
