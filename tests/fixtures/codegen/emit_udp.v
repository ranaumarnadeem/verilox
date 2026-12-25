// @test: codegen
// @desc: elaborated output has the primitives that the design uses, with their delays and initial values, and not the others
// @lrm: VLX-EMIT, 29.3, 29.7, 29.8
// @top: top
primitive udp_latch (q, g, d);
  output q;
  input g, d;
  reg q;
  initial q = 1'b0;
  table
    0 ? : ? : -;
    1 0 : ? : 0;
    (01) 1 : ? : 1;
    1 (?1) : ? : 1;
  endtable
endprimitive

primitive udp_unused (output y, input a);
  table
    0 : 1;
    1 : 0;
  endtable
endprimitive

module top (input g, input [1:0] d, output [1:0] q);
  genvar i;
  generate
    for (i = 0; i < 2; i = i + 1) begin : bits
      udp_latch #(1, 2) u_latch (q[i], g, d[i]);
    end
  endgenerate
endmodule
