// @test: codegen
// @desc: elaborated output declares a type before the localparams that use it, keeps the types of generate blocks and writes out those a declaration itself declares
// @lrm: VLX-EMIT, 6.18, 27.6
// @top: top
module top #(parameter int W = 4) (input logic clk, input logic [W-1:0] a, output logic [W-1:0] y);
  typedef struct packed {logic v; logic [W-1:0] d;} item_t;
  localparam item_t RESET = '{v: 1'b0, d: '1};
  localparam int N = $bits(item_t);
  typedef logic [N-1:0] raw_t;
  struct packed {logic hi; logic [W-2:0] lo;} anon;
  item_t q;
  raw_t r;
  assign anon = a;
  if (W > 2) begin : g
    typedef enum logic [1:0] {IDLE, RUN} state_e;
    typedef struct packed {state_e s; logic [W-1:0] d;} pair_t;
    state_e st;
    pair_t p;
    always_ff @(posedge clk) st <= anon.hi ? RUN : IDLE;
    assign p = {st, a};
    always_ff @(posedge clk) q <= p.s == RUN ? {1'b1, p.d} : RESET;
  end
  assign r = q;
  assign y = r[W-1:0] ^ {1'b0, anon.lo};
endmodule
