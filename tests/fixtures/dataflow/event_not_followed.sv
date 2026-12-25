// @test: dataflow
// @desc: iff in a list of events, a second event control or a wait in an always block, and an event trigger give an unknown condition or value; W-UNFOLLOWED
// @lrm: VLX-DATAFLOW, 9.4.2.3, 9.4.3, 15.5.1
// @top: top
// @expect: warning
// @diag: W-UNFOLLOWED
module top (
  input  logic clk, rst, d,
  output logic listed, first, second, waited, triggered
);
  event go;
  always_ff @(posedge clk iff rst == 0 or posedge rst)
    if (rst) listed <= 1'b0;
    else listed <= d;
  always @(posedge clk) begin
    first <= d;
    @(negedge clk) second <= d;
  end
  always @(posedge clk) wait (d) waited <= 1'b1;
  always @(posedge clk) -> go;
  always @(go) triggered <= d;
endmodule
