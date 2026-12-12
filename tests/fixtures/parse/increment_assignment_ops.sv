// @test: parse
// @desc: increment, decrement and compound assignment operators
// @lrm: 11.4.1, 11.4.2
module m (input logic [7:0] a, output logic [7:0] y);
  always_comb begin
    y = a;
    y++;
    y--;
    ++y;
    y += 2;
    y <<= 1;
    y >>>= 1;
  end
endmodule
