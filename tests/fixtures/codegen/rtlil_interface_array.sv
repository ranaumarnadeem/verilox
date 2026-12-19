// @test: codegen
// @desc: each element of an interface array has its own wires, and an interface port without a modport carries every signal
// @lrm: VLX-RTLIL, 25.3
// @top: top
interface ch_if;
  logic [3:0] v;
  logic [3:0] w;
  assign w = ~v;
endinterface

module drv (ch_if c, input logic [3:0] a);
  assign c.v = a;
endmodule

module top (input logic [3:0] a0, a1, output logic [3:0] y);
  ch_if ch [2] ();
  drv d0 (.c(ch[0]), .a(a0));
  drv d1 (.c(ch[1]), .a(a1));
  assign y = ch[0].w & ch[1].v;
endmodule
