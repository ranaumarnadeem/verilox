// @test: dataflow
// @desc: state machines in members of structures: an enum member loaded with the whole structure, and a member of a nested structure assigned on its own
// @lrm: VLX-DATAFLOW, 6.19, 7.2
// @top: top
module top (
  input  logic clk, rst_n, go,
  output logic busy, sent
);
  typedef enum logic [1:0] {IDLE, RUN, DONE} state_t;
  typedef struct packed { state_t state; logic [3:0] count; } main_t;
  typedef struct { logic valid; struct packed { logic [1:0] mode; logic err; } tx; } link_t;
  main_t r, rin;
  link_t link;

  always_comb begin
    rin = r;
    case (r.state)
      IDLE: if (go) rin.state = RUN;
      RUN: begin
        rin.count = r.count + 1;
        if (r.count == 9) rin.state = DONE;
      end
      default: rin.state = IDLE;
    endcase
  end
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) r <= '{state: IDLE, count: 0};
    else r <= rin;

  always_ff @(posedge clk) begin
    link.valid <= go;
    case (link.tx.mode)
      0: if (link.valid) link.tx.mode <= 2;
      2: link.tx.mode <= 0;
      default: link.tx.mode <= 0;
    endcase
  end
  assign busy = r.state == RUN;
  assign sent = link.tx.mode == 2;
endmodule
