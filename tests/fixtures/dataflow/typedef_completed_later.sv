// @test: dataflow
// @desc: a type named by a forward typedef is the one that a later typedef completes
// @lrm: VLX-DATAFLOW, 6.18
// @top: top
module top (input logic [11:0] a, output logic [11:0] y, output logic is_busy);
  typedef word_t;
  typedef struct pair_t;
  typedef enum state_t;
  word_t x;
  pair_t p;
  state_t s;
  typedef logic [3:0] part_t;
  typedef logic [11:0] word_t;
  typedef struct packed {part_t hi; logic [7:0] lo;} pair_t;
  typedef enum logic [1:0] {IDLE, BUSY = 2} state_t;
  assign x = a;
  assign p = x;
  assign y = {p.lo, p.hi};
  always_comb s = a[0] ? BUSY : IDLE;
  assign is_busy = s == BUSY;
endmodule
