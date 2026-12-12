// @test: parse
// @desc: named blocks with end labels and statement labels
// @lrm: 9.3.5
module m (input logic a, output logic y);
  always_comb begin : comb_blk
    logic t;
    t = a;
    set_y: y = t;
  end : comb_blk
  initial fork : f_blk
  join : f_blk
endmodule
