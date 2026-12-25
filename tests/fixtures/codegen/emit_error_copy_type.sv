// @test: codegen
// @desc: elaborated output reports an enum variable that copies an interface signal typed by a parameter, and copies between signals of an unpacked structure without a type name; packed ones are fine
// @lrm: VLX-EMIT, 6.19.3, 6.22.2, 7.2, 25.3
// @top: top
// @expect: error
// @diag: E-EMIT-UNSUPPORTED
interface holder #(parameter type T = logic);
  T value;
endinterface

module top (input logic go, input logic [1:0] d, output logic [1:0] n, m, p);
  typedef enum logic [1:0] {IDLE, RUN, DONE} state_t;
  state_t state, chosen;
  holder #(.T(state_t)) h ();
  struct { logic [1:0] v; } x, y;
  struct packed { logic [1:0] v; } a, b;
  assign h.value = go ? RUN : IDLE;
  assign state = h.value;
  always_comb chosen = go ? h.value : DONE;
  assign x.v = d;
  assign y = x;
  assign a.v = d;
  assign b = a;
  assign n = state ^ chosen;
  assign m = y.v;
  assign p = b.v;
endmodule
