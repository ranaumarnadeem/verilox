// @test: elab
// @desc: $bits of a packed struct containing an enum is 9
// @lrm: 7.2.1, 20.6.2
// @top: top
typedef enum logic [2:0] {A, B, C} e_t;
typedef struct packed { e_t kind; logic [4:0] len; logic flag; } s_t;

module top (input s_t s, output logic [$bits(s_t)-1:0] raw, output logic [2:0] k);
  assign raw = s;
  assign k   = s.kind;
endmodule
