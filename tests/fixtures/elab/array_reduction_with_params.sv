// @test: elab
// @desc: constant reductions with with clauses: count above 1 (2), sum of squares (110), product at the 4-bit type of the with expression (24 wraps to 8)
// @lrm: 7.12.3
// @top: top
module top (output int y);
  localparam logic [3:0] P [3] = '{4'd1, 4'd2, 4'd3};
  localparam logic [3:0] Q [3:1] = '{4'd5, 4'd6, 4'd7};
  localparam int ABOVE = P.sum() with (int'(item > 4'd1));
  localparam int SQUARES = Q.sum() with (int'(item) * int'(item));
  localparam int WRAPS = P.product() with (item + 4'd1);
  assign y = ABOVE + SQUARES + WRAPS;
endmodule
