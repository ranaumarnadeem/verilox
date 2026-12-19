// @test: codegen
// @desc: a typed let formal casts its actual, and the let's value takes the width of its context
// @lrm: VLX-RTLIL, 11.12
// @top: top
module top (input logic [7:0] a, b, input logic signed [3:0] c, output logic [8:0] s, output logic [11:0] e, output logic [7:0] p);
  let add8(logic [7:0] x, logic [7:0] y) = x + y;
  let ext(logic signed [7:0] v) = v;
  let pick(logic [7:0] x, untyped z = 8'h0f) = x & z;
  localparam logic [7:0] K = add8(8'd200, 8'd100);
  assign s = add8(a, b) + K;
  assign e = ext(c);
  assign p = pick(a + b);
endmodule
