// @test: parse
// @desc: parameter port list where later items omit the parameter keyword
// @lrm: 6.20.2
module m #(int W = 8, X = 2, parameter type T = int, localparam int Z = W * X) ();
endmodule
