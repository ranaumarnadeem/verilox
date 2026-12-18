// @test: dataflow
// @desc: an index past the end of an inner array dimension does not select an element of the next row
// @lrm: VLX-DATAFLOW, 7.4.6
// @top: top
module top (
    input  logic       clk,
    input  logic       we,
    input  logic       row,
    input  logic [1:0] col,
    input  logic [7:0] d,
    output logic [7:0] q,
    output logic [7:0] q0
);
  logic [7:0] m[2][3];
  always_ff @(posedge clk) if (we) m[row][col] <= d;
  assign q = m[row][col];
  assign q0 = m[0][col];
endmodule
