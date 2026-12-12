// @test: preprocess
// @desc: `resetall restores `default_nettype wire for the following module
// @lrm: 22.3, 22.8
`default_nettype none
module a (input wire x, output wire y);
  assign y = x;
endmodule
`resetall
module b (input x, output y);
  assign y = x;
endmodule
