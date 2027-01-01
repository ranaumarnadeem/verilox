// @test: codegen
// @desc: a delay and the value after it stay two numbers, and nets with a value keep their delay, strength and pull
// @lrm: VLX-EMIT, 9.4.5, 5.7.1, 10.3.3, 10.3.4, 6.6.5
// @top: top
module top (input logic clk, input logic [3:0] a, output logic [3:0] q, r, s, output y, z, p);
  always_ff @(posedge clk) begin
    q <= #1 4'd5;
    r <= #1 0 + 8 * a;
    s <= #(1) 'hc;
  end
  wire #2 late = a[0];
  wire (weak0, weak1) #3 light = a[1];
  tri0 held = a[2] ? a[3] : 1'bz;
  assign y = late;
  assign z = light;
  assign p = held;
endmodule
