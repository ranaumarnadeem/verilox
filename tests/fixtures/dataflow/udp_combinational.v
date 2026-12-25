// @test: dataflow
// @desc: the table of a combinational primitive as logic: a multiplexer, an exclusive or, and x for the inputs that no row gives
// @lrm: VLX-DATAFLOW, 29.3.4, 29.4
// @top: top
primitive udp_mux (y, s, a, b);
  output y;
  input s, a, b;
  table
    0 0 ? : 0;
    0 1 ? : 1;
    1 ? 0 : 0;
    1 ? 1 : 1;
    x 0 0 : 0;
  endtable
endprimitive

primitive udp_xor (output y, input a, b);
  table
    00 : 0;
    01 : 1;
    10 : 1;
    11 : 0;
  endtable
endprimitive

primitive udp_power (output y, input a, vdd);
  table
    0 1 : 0;
    1 1 : 1;
  endtable
endprimitive

module top (input s, a, b, input [1:0] v, output m, x, p, output [1:0] w);
  udp_mux #1 u_mux (m, s, a, b);
  udp_xor u_xor (x, a, b);
  udp_power u_power (p, a, b);
  udp_xor u_array [1:0] (w, v, s);
endmodule
