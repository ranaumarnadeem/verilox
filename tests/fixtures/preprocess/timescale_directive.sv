// @test: preprocess
// @desc: `timescale is recorded with its location and applies to following modules
// @lrm: 22.7
`timescale 1ns / 1ps
module a;
endmodule
`timescale 10us / 100ns
module b;
endmodule
