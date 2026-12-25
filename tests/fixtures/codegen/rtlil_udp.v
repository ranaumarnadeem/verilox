// @test: codegen
// @desc: rtlil of primitives: logic as cells, a register with an asynchronous reset and a latch as processes, one instance per bit of an array
// @lrm: VLX-RTLIL, 29.4, 29.5, 29.6
// @top: top
primitive udp_and_not (output y, input a, b);
  table
    1 0 : 1;
    0 ? : 0;
    ? 1 : 0;
  endtable
endprimitive

primitive udp_dffr (output reg q, input clk, d, rst);
  table
    ? ? 1 : ? : 0;
    r 0 0 : ? : 0;
    r 1 0 : ? : 1;
    f ? 0 : ? : -;
    ? * 0 : ? : -;
    ? ? f : ? : -;
  endtable
endprimitive

primitive udp_latch (output reg q, input g, d);
  table
    0 ? : ? : -;
    1 0 : ? : 0;
    1 1 : ? : 1;
  endtable
endprimitive

module top (input clk, rst, input [1:0] d, output y, l, output [1:0] q);
  udp_and_not u_logic (y, d[0], d[1]);
  udp_dffr u_ff [1:0] (q, clk, d, rst);
  udp_latch u_latch (l, clk, d[0]);
endmodule
