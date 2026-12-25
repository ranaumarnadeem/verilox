// @test: dataflow
// @desc: edge rows of a primitive make a register: with an asynchronous reset given as a level, with set over reset, with an enable and a falling clock, and with an initial value
// @lrm: VLX-DATAFLOW, 29.5, 29.6, 29.7
// @top: top
primitive udp_dffr (q, clk, d, rst);
  output q;
  reg q;
  input clk, d, rst;
  initial q = 1'b0;
  table
    //  clk d rst
     ?   ?  1  : ? : 0;
    (01) 0  0  : ? : 0;
    (01) 1  0  : ? : 1;
    (0x) 1  0  : 1 : 1;
    (1?) ?  0  : ? : -;
    (?0) ?  0  : ? : -;
     ?   *  0  : ? : -;
     ?   ? (?0): ? : -;
  endtable
endprimitive

primitive udp_dffsr (output reg q, input s_n, r, c_n, d);
  table
    0 ? ? ? : ? : 1;
    1 1 ? ? : ? : 0;
    1 0 f 0 : ? : 0;
    1 0 f 1 : ? : 1;
    1 0 r ? : ? : -;
    1 0 ? * : ? : -;
    p 0 ? ? : ? : -;
    1 n ? ? : ? : -;
  endtable
endprimitive

primitive udp_dffe (output reg q, input clk, en, d);
  table
    r 1 0 : ? : 0;
    r 1 1 : ? : 1;
    r 0 ? : ? : -;
    n ? ? : ? : -;
    ? * ? : ? : -;
    ? ? * : ? : -;
  endtable
endprimitive

module top (input clk, d, rst, en, set_n, output q, sr, e);
  udp_dffr u_reset (q, clk, d, rst);
  udp_dffsr u_both (sr, set_n, rst, clk, d);
  udp_dffe u_enable (e, clk, en, d);
endmodule
