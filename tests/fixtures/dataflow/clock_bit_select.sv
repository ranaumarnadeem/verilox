// @test: dataflow
// @desc: two bits of one vector are two clocks; a clock and a reset in one vector are told apart; a whole vector clocks on its least significant bit
// @lrm: VLX-DATAFLOW, 9.4.2
// @top: top
module top (
  input  logic [1:0] ck, cr,
  input  logic       d,
  output logic       a, b, c, e
);
  always_ff @(posedge ck[0]) a <= d;
  always_ff @(posedge ck[1]) b <= d;
  always_ff @(posedge cr[0] or negedge cr[1])
    if (!cr[1]) c <= 1'b0;
    else c <= d;
  always_ff @(posedge ck) e <= d;
endmodule
