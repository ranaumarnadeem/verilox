// @test: codegen
// @desc: reductions with with clauses become cells over the mapped elements, at the width of the with expression
// @lrm: VLX-RTLIL, 7.12.3, 7.12.4
// @top: top
module top (input logic [7:0] a [4], input logic [3:0] b [3:0],
            output logic [31:0] s, output logic [31:0] t, output logic [7:0] x,
            output int c, output int d, output int e);
  localparam logic [3:0] P [3] = '{4'd1, 4'd2, 4'd3};
  always_comb begin
    s = a.sum() with (item * 2);
    t = b.sum(v) with (v + v.index);
    x = a.xor() with (item.index[0] ? item : 8'd0);
    c = P.sum() with (int'(item) * item.index);
    d = a.sum() with (item > 8'd3);
    e = b.product() with (int'(item.index) + 1);
  end
endmodule
