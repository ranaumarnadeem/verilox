// Behavioural models of the cells in cells.lib, for tools that need a
// definition for every instance (Pyverilog dataflow).

module BUF(input A, output Y);
  assign Y = A;
endmodule

module NOT(input A, output Y);
  assign Y = ~A;
endmodule

module NAND(input A, input B, output Y);
  assign Y = ~(A & B);
endmodule

module NOR(input A, input B, output Y);
  assign Y = ~(A | B);
endmodule

module DFF(input C, input D, output reg Q);
  always @(posedge C) Q <= D;
endmodule
