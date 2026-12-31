// @test: codegen
// @desc: a module with cells and with logic that uses their nets: a memory, an enum, a function, an input that is an expression
// @lrm: VLX-NETLIST, 23.3.3, 9.2.2.4, 6.19
// @top: top
package p;
  typedef enum logic [1:0] {IDLE, RUN} state_t;
endpackage

module top import p::*; #(parameter int W = 4) (
  input logic clk, input logic [W-1:0] a, inout wire pad, output logic [W-1:0] y, output logic busy
);
  logic [W-1:0] inverted, stored, mem [0:3];
  state_t state;
  function automatic logic [W-1:0] swap(input logic [W-1:0] v);
    for (int i = 0; i < W; i++) swap[i] = v[W-1-i];
  endfunction
  for (genvar i = 0; i < W; i++) begin : g
    not n (inverted[i], a[i]);
  end
  always_ff @(posedge clk) begin
    state <= state == IDLE ? RUN : IDLE;
    mem[a[1:0]] <= inverted;
  end
  assign stored = mem[y[1:0]];
  stage #(W) s (.clk, .d(swap(stored) & {W{pad}}), .state(state), .pad(pad), .q(y));
  assign busy = state != IDLE;
endmodule

module stage import p::*; #(parameter int W = 1) (
  input logic clk, input logic [W-1:0] d, input state_t state, inout wire pad, output logic [W-1:0] q
);
  always_ff @(posedge clk) q <= d;
  assign pad = state == RUN ? q[0] : 1'bz;
endmodule
