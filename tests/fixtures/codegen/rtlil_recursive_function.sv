// @test: codegen
// @desc: a recursive function is expanded until its arguments are constant and decide where it ends
// @lrm: VLX-RTLIL, 13.4.2
// @top: top
module top (input logic [3:0] a, output logic [7:0] y);
  function automatic logic [7:0] ones(input logic [3:0] v);
    if (v == 0) return 0;
    return {7'b0, v[0]} + ones(v >> 1);
  endfunction
  assign y = ones(a);
endmodule
