// @test: codegen
// @desc: names that are keywords only in newer standards are escaped, also inside functions
// @lrm: VLX-EMIT, 22.14, 5.6.1, 5.6.2
// @top: top
`begin_keywords "1364-2005"
module top (input [3:0] a, output [3:0] y);
  function [3:0] flip;
    input [3:0] bit;
    reg [3:0] local;
    begin
      local = ~bit;
      flip = local;
    end
  endfunction
  wire [3:0] do;
  assign do = flip(a);
  assign y = do;
endmodule
`end_keywords
