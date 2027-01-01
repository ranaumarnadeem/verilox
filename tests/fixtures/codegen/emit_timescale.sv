// @test: codegen
// @desc: modules keep their timescale, time unit and the lifetime of their functions
// @lrm: VLX-EMIT, 22.7, 3.14.2, 6.21
// @top: top
`define UNIT 10ns
`timescale `UNIT / 1ps
module automatic counts (input logic [3:0] a, output logic [3:0] y);
  function logic [3:0] bits(logic [3:0] v);
    logic [3:0] n = 0;
    for (int i = 0; i < 4; i++) n += v[i];
    return n;
  endfunction
  always_comb y = bits(a);
endmodule
`timescale 1 us / 100 ns
module waits (input logic a, output logic y);
  assign #1.5 y = a;
endmodule
module own (input logic a, output logic y);
  timeunit 1ns;
  timeprecision 1ps;
  assign #2 y = a;
endmodule
`timescale 1ns / 1ns
module top (input logic [3:0] a, output logic [3:0] y, output logic w, o);
  counts c (.a, .y);
  waits u (.a(a[0]), .y(w));
  own v (.a(a[1]), .y(o));
endmodule
