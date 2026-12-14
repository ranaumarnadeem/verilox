// @test: dataflow
// @desc: bit and part selects of a procedural local read and write only those bits
// @lrm: VLX-DATAFLOW, 7.4.6, 9.3.4
// @top: top
module top (input logic [3:0] a, output logic [1:0] y, output logic z);
  always_comb begin
    logic [3:0] t;
    t = a;
    t[1] = 1'b0;
    y = t[2:1];
    z = t[3];
  end
endmodule
