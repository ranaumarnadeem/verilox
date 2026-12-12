// @test: preprocess
// @desc: `celldefine and `unconnected_drive regions are recorded
// @lrm: 22.9, 22.10
`celldefine
`unconnected_drive pull1
module inv_cell (input a, output y);
  assign y = ~a;
endmodule
`nounconnected_drive
`endcelldefine
module top;
endmodule
