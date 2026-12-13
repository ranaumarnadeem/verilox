// @test: dataflow
// @desc: nested ifs combine into one enable: register q loads d when en_outer && en_inner, else holds
// @lrm: VLX-DATAFLOW
// @top: top
module top (input logic clk, en_outer, en_inner, input logic [7:0] d, output logic [7:0] q);
  always_ff @(posedge clk)
    if (en_outer)
      if (en_inner)
        q <= d;
endmodule
