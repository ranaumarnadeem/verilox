// @test: dataflow
// @desc: a chain through the bits of one vector is not a loop; a path from a bit back to itself is, W-COMB-LOOP
// @lrm: VLX-DATAFLOW, 11.4.8, 11.4.10
// @top: top
// @expect: warning
// @diag: W-COMB-LOOP
module top (
  input logic [3:0] a, b, input logic cin,
  output logic [4:0] carry, output logic [3:0] seen, ring
);
  assign carry = {(a & b) | (carry[3:0] & (a | b)), cin};
  assign seen = a | (seen >> 1);
  assign ring = a ^ {ring[2:0], ring[3]};
endmodule
