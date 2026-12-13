// @test: codegen
// @desc: normalized emitter keeps typedef names (unit and module scope) instead of expanding them to their base types
// @lrm: VLX-EMIT, 6.18
typedef logic [7:0] byte_t;
typedef enum logic [1:0] {IDLE, RUN, DONE} state_e;

module m (input logic clk, input byte_t d, output byte_t q, output state_e st);
  typedef struct packed {
    byte_t data;
    logic  valid;
  } beat_t;

  beat_t beat;
  assign beat = '{data: d, valid: 1'b1};

  always_ff @(posedge clk) begin
    q  <= beat.data;
    st <= beat.valid ? RUN : IDLE;
  end
endmodule
