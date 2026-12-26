// @test: dataflow
// @desc: a signed constant with fewer bits than the state has zeros above it when the operator it is in is not signed, for a branch, a mask and a reset
// @lrm: VLX-DATAFLOW, 11.8.1, 11.8.2
// @top: top
module top (input logic clk, rst, go, stop, output logic [2:0] masked, chosen, extended);
  localparam logic signed [1:0] B = 2'b10;
  always_ff @(posedge clk)
    case (masked)
      0: masked <= {2{go}} & B;
      2: if (stop) masked <= 0;
      default: masked <= 0;
    endcase
  always_ff @(posedge clk)
    if (rst) chosen <= {B};
    else if (chosen == 2) chosen <= go ? B : 3'd0;
    else chosen <= 2;
  always_ff @(posedge clk)
    if (extended == 0) begin if (go) extended <= B; end
    else extended <= 0;
endmodule
