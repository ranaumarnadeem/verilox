// @test: dataflow
// @desc: ++i inside an expression gives the value after it
// @lrm: VLX-DATAFLOW, 11.4.2
// @top: top
module top (input logic [3:0] a, output logic [3:0] y, z);
  always_comb begin
    y = a;
    z = ++y;
    z = z + --y;
  end
endmodule
