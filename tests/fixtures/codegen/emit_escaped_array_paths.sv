// @test: codegen
// @desc: elaborated output keeps the blank after the escaped name of an instance array in a path to an element
// @lrm: VLX-EMIT, 5.6.1, 23.6, 23.3.3.5
// @top: top
module leaf (input logic i);
  logic n;
  assign n = ~i;
endmodule

module top (input logic [1:0] a, output logic y);
  leaf \cells.v [1:0] (.i(a));
  assign y = \cells.v [0].n ^ \cells.v [1].n;
endmodule
