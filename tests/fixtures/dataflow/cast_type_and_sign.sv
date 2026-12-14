// @test: dataflow
// @desc: enum, struct and sign casts keep their operand's bits and dependencies
// @lrm: VLX-DATAFLOW, 6.24.1
// @top: top
module top (
    input  logic [6:0]  instr,
    input  logic [7:0]  raw,
    input  logic [7:0]  u,
    input  logic signed [7:0] s,
    output logic        is_jal,
    output logic [3:0]  hi,
    output logic        lt,
    output logic [31:0] word
);
  typedef enum logic [6:0] { OP_LOAD = 7'h03, OP_JAL = 7'h6f } opcode_e;
  typedef struct packed { logic [3:0] hi; logic [3:0] lo; } pair_t;
  opcode_e op;
  pair_t   p;
  assign op = opcode_e'(instr);
  assign is_jal = op == OP_JAL;
  assign p = pair_t'(raw);
  assign hi = p.hi;
  assign lt = signed'(u) < s;
  assign word = int'(unsigned'(s));
endmodule
