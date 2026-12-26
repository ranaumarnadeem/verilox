// @test: dataflow
// @desc: a port connection extends a narrower signed expression or output port with its sign, an unsigned one with zeros
// @lrm: VLX-DATAFLOW, 23.3.3, 11.6.1
// @top: top
// @expect: warning
// @diag: W-PORT-WIDTH
module pass (input logic [7:0] a, output logic signed [3:0] o);
  assign o = a[3:0];
endmodule
module top (
  input logic signed [3:0] b, input logic [3:0] c,
  output logic [7:0] x, y, z
);
  pass u_signed (.a(b), .o(x));
  pass u_unsigned (.a(c), .o(y));
  pass u_constant (.a(-4'sd1), .o(z));
endmodule
