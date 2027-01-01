// @test: dataflow
// @desc: specparams of a specify block are constants of the module, pulse limits and alternatives in it are skipped
// @lrm: VLX-DATAFLOW, 6.20.5, 30.3, 30.7.1
// @top: top
module top (input clk, input [3:0] d, output reg [3:0] q, output [3:0] y);
  specify
    specparam tCQ = 2;
    specparam [3:0] LIMIT = 4 + 5;
    specparam tSU = 1:2:3;
    specparam PATHPULSE$clk$q = (1, 2);
    (clk *> q) = (tCQ, tSU);
  endspecify
  always @(posedge clk) q <= #tCQ d;
  assign y = d > LIMIT ? LIMIT : d;
endmodule
