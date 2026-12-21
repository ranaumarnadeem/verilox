// @test: elab
// @desc: nets declared with a user-defined nettype, and with a nettype naming another, are nets of its data type; the resolution function is noted, not modeled
// @lrm: 6.6.7
// @top: top
// @diag: N-NONSYNTH
module top (input logic [3:0] a, output logic [3:0] y);
  function automatic logic [3:0] any_set (input logic [3:0] d []);
    any_set = '0;
    foreach (d[i]) any_set |= d[i];
  endfunction
  nettype logic [3:0] wbus with any_set;
  nettype wbus wbus2;
  wbus n;
  wbus2 m;
  assign n = a;
  assign m = n;
  assign y = m;
endmodule
