// @test: parse
// @desc: standard-cell library style: celldefine, UDP instance, specify
// @lrm: VLX-NETLIST, 22.10, 29
// @diag: N-NONSYNTH
`timescale 1ns/1ps
`celldefine
module lib_dff (CLK, D, Q);
  input CLK, D;
  output Q;
  udp_dff i0 (Q, CLK, D);
  specify
    (posedge CLK => (Q +: D)) = (0.1, 0.1);
  endspecify
endmodule
`endcelldefine

primitive udp_dff (q, clk, d);
  output q;
  reg q;
  input clk, d;
  table
    (01) 0 : ? : 0;
    (01) 1 : ? : 1;
    (0?) ? : ? : -;
    ?   (??) : ? : -;
  endtable
endprimitive
