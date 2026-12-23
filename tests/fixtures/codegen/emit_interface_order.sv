// @test: codegen
// @desc: elaborated output declares the signals of an interface before its modports, module functions after the signals they read, and lets
// @lrm: VLX-EMIT, 25.5, 13.4, 11.12
// @top: top
interface bus;
  logic v;
  logic [3:0] d;
  modport src (output v, output d);
  modport dst (input v, input d);
endinterface

module top (input logic [3:0] a, output logic [3:0] y, output logic z);
  logic [3:0] mask;
  function automatic logic [3:0] masked(input logic [3:0] x);
    return x & mask;
  endfunction
  let odd(x) = ^x;
  bus b [2] ();
  assign mask = {4{b[0].v}};
  assign b[0].v = odd(a);
  assign b[0].d = a;
  assign y = masked(b[0].d);
  assign z = b[0].v;
endmodule
