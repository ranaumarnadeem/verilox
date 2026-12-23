// @test: codegen
// @desc: elaborated output gives the types, functions, constants and block labels of generate blocks their hierarchical names and leaves names alone that a block or loop declares itself
// @lrm: VLX-EMIT, 27.4, 27.6, 23.9
// @top: top
module top (input logic [3:0] a, output logic [3:0] y, z, w);
  for (genvar i = 0; i < 2; i++) begin : g
    typedef struct packed {logic hi; logic lo;} pair_t;
    typedef enum logic [1:0] {IDLE, RUN} state_t;
    localparam pair_t CFG = '{hi: i[0], lo: 1'b1};
    localparam int TAB [2] = '{i, i + 2};
    logic t;
    state_t s;
    function automatic logic mix(input logic x);
      return x ^ t;
    endfunction : mix
    assign t = a[i];
    assign s = t ? RUN : IDLE;
    always_comb begin : blk
      automatic pair_t p = pair_t'(s);
      logic t;
      t = 1'b0;
      for (int i = 0; i < 4; i++) t ^= a[i];
      y[2*i+:2] = {t, p.lo};
    end : blk
    assign z[2*i+:2] = {mix(a[3]), CFG.hi ^ CFG.lo};
    assign w[2*i+:2] = TAB[1][1:0];
  end
endmodule
