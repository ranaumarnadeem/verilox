// @test: dataflow
// @desc: a table that is neither logic, a latch nor a register with a known next value: the output is unknown and reads the inputs; W-UNFOLLOWED
// @lrm: VLX-DATAFLOW, 29.6
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
primitive udp_toggle (output reg q, input clk, t);
  table
    r 1 : 0 : 1;
    r 1 : 1 : 0;
    r 0 : ? : -;
    n ? : ? : -;
    ? * : ? : -;
  endtable
endprimitive

module top (input clk, t, output q);
  udp_toggle u_toggle (q, clk, t);
endmodule
