// @test: codegen
// @desc: elaborated output reports a port with the name of an instance or a function of the module
// @expect: error
// @diag: E-EMIT-UNSUPPORTED
// @lrm: VLX-EMIT, 23.2.2.1
// @top: top
module inv (input logic a, output logic o);
  assign o = ~a;
endmodule
module leaf (.b({a, c}), .f(y));
  input a, c;
  output y;
  wire t;
  function f(input x);
    f = x ^ 1'b1;
  endfunction
  inv b (a, t);
  assign y = f(t) & c;
endmodule
module top (input logic [1:0] i, output logic y);
  leaf u (.b(i), .f(y));
endmodule
