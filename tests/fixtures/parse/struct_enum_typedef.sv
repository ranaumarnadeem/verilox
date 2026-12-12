// @test: parse
// @desc: enum with explicit values, packed struct and packed union, member access
// @lrm: 6.18, 6.19, 7.2.1, 7.3.1
typedef enum logic [1:0] {IDLE, BUSY = 2'd2, DONE} state_e;
typedef struct packed {
  logic       valid;
  logic [7:0] data;
  state_e     state;
} pkt_t;
typedef union packed { logic [10:0] raw; pkt_t pkt; } pkt_u;

module m (input pkt_t in, output logic [7:0] data);
  pkt_u u;
  assign u.pkt = in;
  assign data  = in.valid ? in.data : 8'h00;
endmodule
