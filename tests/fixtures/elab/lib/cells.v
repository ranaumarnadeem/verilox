`celldefine
module NAND2X1 (A, B, Y);
  input A, B;
  output Y;
  nand g (Y, A, B);
endmodule
`endcelldefine

`celldefine
module INVX1 (A, Y);
  input A;
  output Y;
  not g (Y, A);
endmodule
`endcelldefine

`celldefine
module BUFX1 (A, Y);
  input A;
  output Y;
  buf g (Y, A);
endmodule
`endcelldefine
