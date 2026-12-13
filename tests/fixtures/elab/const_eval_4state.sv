// @test: elab
// @desc: x and z in constant expressions: arithmetic goes all x, logic ops keep known bits, === compares x
// @lrm: 11.4, VLX-CONST
// @top: top
module top (output logic [3:0] y);
  localparam logic [3:0] A    = 4'b10x1;
  localparam logic [3:0] SUM  = A + 4'd1;                 // 4'bxxxx: any x bit makes the sum x
  localparam logic [3:0] AND0 = A & 4'b0000;              // 4'b0000: 0 dominates &
  localparam logic [3:0] OR1  = A | 4'b0010;              // 4'b1011: 1 dominates |
  localparam logic [3:0] ZAND = 4'bz0z1 & 4'b1111;        // 4'bx0x1: z reads as x
  localparam logic       EQ   = A == 4'b10x1;             // 1'bx
  localparam logic       CEQ  = A === 4'b10x1;            // 1'b1
  localparam logic [3:0] SEL  = 1'bx ? 4'b1100 : 4'b1010; // 4'b1xx0: unknown condition merges bits
  assign y = SUM;
endmodule
