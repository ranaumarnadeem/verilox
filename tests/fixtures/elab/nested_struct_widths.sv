// @test: elab
// @desc: pkt_t is 14 bits with h.op at [13:11], h.v at [10], data at [9:2], crc at [1:0]
// @lrm: 7.2.1
// @top: top
typedef struct packed { logic [2:0] op; logic v; } hdr_t;
typedef struct packed { hdr_t h; logic [7:0] data; logic [1:0] crc; } pkt_t;

module top (input pkt_t p, output logic [2:0] op, output logic [7:0] data);
  localparam pkt_t K = 14'b101_1_10100101_10;
  localparam logic [2:0] K_OP   = K.h.op;  // 3'd5
  localparam logic       K_V    = K.h.v;   // 1'b1
  localparam logic [7:0] K_DATA = K.data;  // 8'hA5
  localparam logic [1:0] K_CRC  = K.crc;   // 2'd2
  assign op   = p.h.op;
  assign data = p.data;
endmodule
