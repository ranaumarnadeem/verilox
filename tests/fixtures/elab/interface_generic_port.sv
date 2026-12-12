// @test: elab
// @desc: generic interface port bound at instantiation, explicit modport selection
// @lrm: 25.3, 25.5
// @top: top
interface pair_if;
  logic a, b;
  modport m (output a, input b);
endinterface

module drv (interface p);
  assign p.a = ~p.b;
endmodule

module top (input logic x, output logic y);
  pair_if i ();
  assign i.b = x;
  assign y   = i.a;
  drv u (.p(i.m));
endmodule
