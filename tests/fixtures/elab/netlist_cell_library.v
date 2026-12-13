// @test: elab
// @desc: NAND2X1 and INVX1 come from the -v library, so they elaborate as modules; unused BUFX1 is not a top
// @lrm: VLX-NETLIST
// @top: top
// @library: lib/cells.v
module top (a, b, y);
  input a;
  input b;
  output y;
  wire n1;
  NAND2X1 u1 (.A(a), .B(b), .Y(n1));
  INVX1   u2 (.A(n1), .Y(y));
endmodule
