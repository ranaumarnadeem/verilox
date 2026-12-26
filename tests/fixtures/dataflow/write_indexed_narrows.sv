// @test: dataflow
// @desc: a value wider than the bits it is assigned to at a run-time index loses its upper bits before the bits are put together
// @lrm: VLX-DATAFLOW, 11.6.1, 11.5.1
// @top: top
// @expect: warning
// @diag: W-WIDTH-TRUNC
module top (
  input logic [3:0] v, input logic [2:0] s, input logic [1:0] c,
  output logic [7:0] bits, part, fixed
);
  always_comb begin
    bits = 8'd0;
    bits[s] = v;
  end
  always_comb begin
    part = 8'd0;
    part[c +: 2] = v + 4'd1;
  end
  always_comb begin
    fixed = 8'd0;
    for (int i = 0; i < 2; i++) fixed[4 * i] = v;
  end
endmodule
