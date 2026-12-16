// @test: dataflow
// @desc: disable of an enclosing block skips the rest of it
// @lrm: VLX-DATAFLOW, 9.6.2
// @top: top
module top (input [1:0] a, output reg [1:0] y);
  always @* begin : pick
    y = 2'd0;
    if (a[0]) disable pick;
    y = 2'd1;
    if (a[1]) disable pick;
    y = 2'd2;
  end
endmodule
