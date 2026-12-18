// @test: codegen
// @desc: a write at a run-time position cuts off the bits past the end and does not reach the next element
// @lrm: VLX-RTLIL, 11.5.1, 7.4.6
// @top: top
module top (
    input  logic            clk,
    input  logic            i,
    input  logic [1:0]      at,
    input  logic [2:0]      bit_at,
    input  logic [1:0]      d,
    input  logic [3:0]      q,
    output logic [3:0]      y,
    output logic [1:0][3:0] p,
    output logic [3:0]      r
);
  logic [3:0] m[2];
  always_comb begin
    y = q;
    y[at -: 2] = d;
    p = {q, q};
    p[i][bit_at] = d[0];
  end
  always_ff @(posedge clk) m[i][at -: 2] <= d;
  assign r = m[i];
endmodule
