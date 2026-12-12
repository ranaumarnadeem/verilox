// @test: parse
// @desc: wildcard equality ==? and inequality !=?
// @lrm: 11.4.6
module m (input logic [3:0] a, output logic y0, y1);
  assign y0 = a ==? 4'b1??0;
  assign y1 = a !=? 4'bx01z;
endmodule
