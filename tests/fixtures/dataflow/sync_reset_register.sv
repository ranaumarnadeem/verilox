// @test: dataflow
// @desc: register q: clock clk posedge, synchronous reset srst active high to 0, next d; srst is not in the sensitivity list
// @lrm: VLX-DATAFLOW, 9.2.2.4
// @top: top
module top (input logic clk, srst, input logic [3:0] d, output logic [3:0] q);
  always_ff @(posedge clk)
    if (srst) q <= '0;
    else      q <= d;
endmodule
