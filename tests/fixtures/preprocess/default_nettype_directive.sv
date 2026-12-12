// @test: preprocess
// @desc: `default_nettype regions recorded: none for module a, wire again for module b
// @lrm: 22.8
`default_nettype none
module a (input wire x, output wire y);
  assign y = x;
endmodule
`default_nettype wire
module b (input x, output y);
  assign y = x;
endmodule
