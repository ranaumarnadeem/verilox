// @test: codegen
// @desc: elaborated output reports a module's own enum or unpacked structure passed as a type parameter: an output driving the enum, an enum method and a structure port
// @lrm: VLX-EMIT, 6.19.3, 6.19.5, 6.20.3, 6.22.2
// @top: top
// @expect: error
// @diag: E-EMIT-UNSUPPORTED
module follow #(parameter type T = logic) (input logic clk, input T d, output T q);
  always_ff @(posedge clk) q <= d;
endmodule

module step #(parameter type T = logic) (input T d, output logic [1:0] n);
  assign n = d.next();
endmodule

module top (input logic clk, go, output logic [1:0] n, output logic v);
  typedef enum logic [1:0] {IDLE, RUN, DONE} state_t;
  typedef struct { logic v; } pair_t;
  state_t a, b;
  pair_t x, y;
  assign a = go ? RUN : IDLE;
  assign x.v = go;
  follow #(.T(state_t)) u_enum (.clk, .d(a), .q(b));
  follow #(.T(pair_t)) u_struct (.clk, .d(x), .q(y));
  step #(.T(state_t)) u_step (.d(b), .n);
  assign v = y.v;
endmodule
