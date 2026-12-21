// @test: dataflow
// @desc: a with clause maps each element before the reduction, which has the type of the with expression; item.index counts from the left bound
// @lrm: VLX-DATAFLOW, 7.12.3, 7.12.4
// @top: top
module top (input logic [7:0] a [4], input logic [3:0] b [3:0],
            output logic [31:0] s, t, output logic [7:0] x, output logic [31:0] d);
  always_comb begin
    s = a.sum() with (item * 2);
    t = b.sum(v) with (v + v.index);
    x = a.xor() with (item.index[0] ? item : 8'd0);
    d = a.sum() with (item > 8'd3);
  end
endmodule
