// @test: elab
// @desc: only an instance of a primitive can go without a name
// @expect: error
// @diag: E-INSTANCE-NAME
// @lrm: 23.3.2, 29.8
// @top: top
primitive inv (output y, input a);
  table
    0 : 1;
    1 : 0;
  endtable
endprimitive

module child (input logic a, output logic y);
  assign y = !a;
endmodule

module top (input logic a, output logic x, y, z);
  inv (x, a);
  child (.a(a), .y(y));
  child u_child (.a(a), .y(z));
endmodule
