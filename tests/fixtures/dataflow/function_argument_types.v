// @test: dataflow
// @desc: a declaration after an argument of an old-style function or task only gives its type
// @lrm: VLX-DATAFLOW, 13.3, 13.4, 13.4.3
// @top: top
module top (input [7:0] a, output [7:0] y, w, output reg [7:0] z);
  function integer clog2;
    input value;
    integer value;
    for (clog2 = 0; value > 0; clog2 = clog2 + 1) value = value >> 1;
  endfunction
  function [7:0] inc;
    input v;
    reg [7:0] v, one;
    begin
      one = 1;
      inc = v + one;
    end
  endfunction
  task double;
    input v;
    output r;
    reg [7:0] v;
    reg [7:0] r;
    r = v << 1;
  endtask
  localparam WIDTH = clog2(200);
  assign w = WIDTH;
  assign y = inc(a);
  always @* double(a, z);
endmodule
