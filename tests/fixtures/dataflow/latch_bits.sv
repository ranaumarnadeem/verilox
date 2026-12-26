// @test: dataflow
// @desc: a latch warning names the bits; those next to each other are one warning, W-LATCH-INFERRED
// @lrm: VLX-DATAFLOW, 9.2.2.3
// @top: top
// @expect: warning
// @diag: W-LATCH-INFERRED
module top (input logic en, input logic [3:0] a, output logic [7:0] q, output logic [1:0][3:0] p);
  always @* begin
    q[3:0] = a;
    if (en) begin
      q[5:4] = a[1:0];
      q[6] = a[2];
    end
    q[7] = 1'b0;
    p[0] = a;
    if (en) p[1] = a;
  end
endmodule
