// @test: dataflow
// @desc: a value read back from a narrower variable keeps the truncation of its assignment
// @lrm: VLX-DATAFLOW, 10.4, 11.6.1
// @top: top
// @expect: warning
// @diag: W-WIDTH-TRUNC
module top (input logic [7:0] a, input logic c, output logic y, output logic [3:0] w);
  logic [3:0] t;
  always_comb begin
    t = a + 1;
    if (c) t = a - 1;
    y = t > 3;
    w = t;
  end
endmodule
