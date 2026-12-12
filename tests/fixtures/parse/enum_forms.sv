// @test: parse
// @desc: anonymous enum, explicit base type, name ranges
// @lrm: 6.19
module m;
  enum {RED, GREEN, BLUE} color;
  enum int unsigned {A = 1, B = 4} e1;
  enum logic [2:0] {S[3], T[5:6]} e2;
  typedef enum bit {OFF, ON} sw_e;
  sw_e sw;
endmodule
