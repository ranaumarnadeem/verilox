// @test: codegen
// @desc: a loop bounded by an argument unrolls for a call with a constant
// @lrm: VLX-RTLIL, 13.4, 12.7.1
// @top: top
module top (input logic [3:0] a, output logic y);
  function automatic logic any(input logic [3:0] x, input int n);
    any = 1'b0;
    for (int i = 0; i < n; i++) any |= x[i];
  endfunction
  assign y = any(a, 3);
endmodule
