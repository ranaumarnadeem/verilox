// @test: elab
// @desc: assignment patterns in parameters: struct by name with default (160), positional (89), array by index (TABLE[1] = 7), replication (170)
// @lrm: 10.9.1, 10.9.2
// @top: top
module top (output logic [7:0] y);
  typedef struct packed { logic [2:0] op; logic v; logic [3:0] len; } cmd_t;
  localparam cmd_t BY_NAME = '{op: 3'd5, default: '0};
  localparam cmd_t BY_POS = '{3'd2, 1'b1, 4'd9};
  localparam logic [3:0] TABLE [4] = '{1: 4'd7, default: 4'd1};
  localparam logic [3:0][1:0] REP = '{4{2'b10}};
  localparam logic [3:0] PICK = TABLE[1];
  assign y = BY_NAME ^ BY_POS ^ REP ^ {4'd0, PICK};
endmodule
