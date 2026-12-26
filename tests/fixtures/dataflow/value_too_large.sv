// @test: dataflow
// @desc: a value that doubles at every step stops growing at 65536 terms and is unknown over what it reads, W-UNFOLLOWED
// @lrm: VLX-DATAFLOW, 12.7.1
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
module top (input logic [7:0] a, output logic [7:0] y, z);
  always_comb begin
    y = a;
    for (int i = 0; i < 14; i++) y = (y << 1) ^ (y >> 3);
  end
  always_comb begin
    z = a;
    for (int i = 0; i < 2; i++) z = (z << 1) ^ (z >> 3);
  end
endmodule
