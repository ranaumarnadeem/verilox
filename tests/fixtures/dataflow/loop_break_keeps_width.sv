// @test: dataflow
// @desc: a value with fewer bits than the part of the variable it is assigned to keeps the zeros above it when a `break` rules out its other branch
// @lrm: VLX-DATAFLOW, 11.6.1, 12.8
// @top: top
module top (input logic [7:0] a, c, output logic [7:0] v);
  logic [7:0] k;
  always_comb begin
    k = a;
    v = 0;
    for (int i = 0; i < 2; i++) begin
      if (c[0]) break;
      k[3:1] = |c;
      v = k;
    end
  end
endmodule
