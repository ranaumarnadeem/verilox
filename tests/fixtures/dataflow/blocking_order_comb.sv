// @test: dataflow
// @desc: the second blocking write to t reads the first, so y = (a & b) | c; reading t after writing it is not a loop
// @lrm: VLX-DATAFLOW, 10.4.1
// @top: top
module top (input logic a, b, c, output logic y);
  logic t;
  always_comb begin
    t = a & b;
    t = t | c;
    y = t;
  end
endmodule
