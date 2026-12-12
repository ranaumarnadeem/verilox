// @test: lex
// @desc: 128-bit and 1024-bit literals keep every bit
// @lrm: 5.7.1
module m;
  localparam logic [127:0]  A = 128'hFFFF_FFFF_FFFF_FFFF_FFFF_FFFF_FFFF_FFFF;
  localparam logic [1023:0] B = 1024'h1 << 1000;
  localparam logic [99:0]   C = 100'b1;
endmodule
