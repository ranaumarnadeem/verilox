// @test: elab
// @desc: $clog2 of 0, 1, powers of two, -1 (read as unsigned) and a 65-bit value; $bits of types
// @lrm: 20.6.2, 20.8.1
// @top: top
module top;
  typedef logic [3:0] nib_t;
  typedef nib_t arr_t [3];
  typedef struct packed { nib_t hi; logic [2:0] lo; } s_t;

  localparam int C0   = $clog2(0);              // 0
  localparam int C1   = $clog2(1);              // 0
  localparam int C8   = $clog2(8);              // 3
  localparam int C9   = $clog2(9);              // 4
  localparam int CNEG = $clog2(-1);             // 32: the argument is 32'hFFFF_FFFF
  localparam int CBIG = $clog2(65'd1 << 64);    // 64

  localparam int B_INT  = $bits(int);              // 32
  localparam int B_PACK = $bits(logic [2:0][4:0]); // 15
  localparam int B_S    = $bits(s_t);              // 7
  localparam int B_ARR  = $bits(arr_t);            // 12: fixed-size unpacked arrays count
endmodule
