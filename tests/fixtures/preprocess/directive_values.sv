// @test: preprocess
// @desc: values of directives come from macros, stand on a later line or between comments
// @lrm: 22.7, 22.8, 22.9, 22.14, 22.5.1
`define UNIT 1ns
`define STEP 100 ps
`timescale `UNIT/`STEP
module a; endmodule
/* before */ `timescale /* the unit */ 10 ns // and
  / 1 ns
module b; endmodule
`default_nettype /* none
  by default */ none
module c; endmodule
`unconnected_drive
pull1
module d (input x); endmodule
`nounconnected_drive
`begin_keywords // of Verilog
"1364-2005"
module e (input logic); endmodule
`end_keywords
