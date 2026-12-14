// @test: dataflow
// @desc: struct patterns by name, position, default, nesting and in ?: branches become concatenations
// @lrm: VLX-DATAFLOW, 10.9
// @top: top
module top (
    input  logic       a,
    input  logic [1:0] mode,
    input  logic [3:0] data,
    output logic [7:0] by_name,
    output logic [7:0] by_position,
    output logic [7:0] with_default,
    output logic [9:0] nested
);
  typedef struct packed { logic en; logic [1:0] mode; logic [3:0] data; logic spare; } cfg_t;
  typedef struct packed { logic valid; cfg_t cfg; logic last; } pkt_t;
  cfg_t c1, c2, c3;
  pkt_t p;
  assign c1 = '{mode: mode, data: data, en: a, spare: 1'b0};
  assign c2 = '{a, mode, data, 1'b1};
  assign c3 = '{data: data, default: '0};
  always_comb p = a ? '{valid: a, cfg: '{en: 1'b1, mode: 2'd3, data: data, spare: a}, last: 1'b0}
                    : '{default: '1};
  assign by_name = c1;
  assign by_position = c2;
  assign with_default = c3;
  assign nested = p;
endmodule
