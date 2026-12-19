// @test: codegen
// @desc: functions and tasks of an interface are inlined where they are called, and read its signals through the modport
// @lrm: VLX-RTLIL, 25.3, 25.5, 13.4
// @top: top
interface bus_if;
  logic [7:0] key;
  function automatic logic [7:0] rot(input logic [7:0] x);
    return {x[6:0], x[7]};
  endfunction
  function automatic logic [7:0] mix(input logic [7:0] x);
    return rot(x) ^ key;
  endfunction
  task automatic put(input logic [7:0] x, output logic [7:0] o);
    o = x & key;
  endtask
  modport m (input key, import mix, import put);
endinterface

module use_if (bus_if.m b, input logic [7:0] a, output logic [7:0] y, z);
  assign y = b.mix(a);
  always_comb b.put(a, z);
endmodule

module top (input logic [7:0] a, k, output logic [7:0] y, z, w);
  bus_if bus ();
  assign bus.key = k;
  use_if u (.b(bus), .a(a), .y(y), .z(z));
  assign w = bus.mix(~a);
endmodule
