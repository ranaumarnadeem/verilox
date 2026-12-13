// @test: dataflow
// @desc: x and y swap on each clock: next x is the old y, next y is the old x, no combinational path between them
// @lrm: VLX-DATAFLOW, 10.4.2
// @top: top
module top (input logic clk, output logic [3:0] x, y);
  always_ff @(posedge clk) begin
    x <= y;
    y <= x;
  end
endmodule
