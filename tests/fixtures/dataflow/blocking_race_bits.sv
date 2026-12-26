// @test: dataflow
// @desc: blocks race for the bits that one assigns with = and another reads, not for the rest of the vector, W-RACE
// @lrm: VLX-DATAFLOW, 10.4, 11.5.1
// @top: top
// @expect: warning
// @diag: W-RACE
module top (input logic clk, input logic [1:0] d, output logic x, y, z);
  logic [1:0] s, t;
  struct packed { logic valid; logic data; } p;
  always @(posedge clk) begin
    s[0] = d[0];
    t[0] = d[0];
    p.valid = d[1];
  end
  always @(posedge clk) begin
    s[1] <= d[1];
    p.data <= d[0];
  end
  always @(posedge clk) begin
    x <= s[1];
    y <= t[0];
    z <= p.data;
  end
endmodule
