// @test: dataflow
// @desc: for loop in always_comb unrolls to parity = d[0] ^ d[1] ^ d[2] ^ d[3]
// @lrm: VLX-DATAFLOW, 12.7
// @top: top
module top (input logic [3:0] d, output logic parity);
  always_comb begin
    parity = 1'b0;
    for (int i = 0; i < 4; i++)
      parity = parity ^ d[i];
  end
endmodule
