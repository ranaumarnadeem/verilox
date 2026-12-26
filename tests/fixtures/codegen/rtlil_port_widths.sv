// @test: codegen
// @desc: rtlil extends an output port that is narrower than its net with its sign or zeros, and computes a connected expression at the width of the port
// @lrm: VLX-RTLIL, 23.3.3, 11.6.1
// @top: top
// @expect: warning
// @diag: W-PORT-WIDTH
module narrow (input logic [3:0] a, output logic signed [3:0] s, output logic [3:0] u);
  assign s = a, u = a;
endmodule
module top (
  input logic signed [3:0] b, input logic [3:0] c,
  output logic [7:0] x, y, sum, output logic [2:0] high, low
);
  narrow u_out (.a(c), .s(x), .u(y));
  narrow u_split (.a(c), .s(), .u({high, low}));
  wide u_in (.a(b + c), .y(sum));
endmodule
module wide (input logic [7:0] a, output logic [7:0] y);
  assign y = a;
endmodule
