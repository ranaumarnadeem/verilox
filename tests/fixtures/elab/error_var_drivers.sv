// @test: elab
// @desc: a variable with a continuous assignment and a procedural one, two continuous assignments, or an output port and a procedural assignment is an error; separate bits are not
// @lrm: 6.5
// @top: top
// @expect: error
// @diag: E-VAR-DRIVERS
module src (output logic [3:0] o);
  assign o = 4'd1;
endmodule

module top (input logic clk, input logic [3:0] d, output logic [3:0] m, n, p, s);
  assign m = d;
  always_ff @(posedge clk) m <= ~d;
  assign n = d;
  assign n = ~d;
  src u (.o(p));
  always_comb p = d;
  assign s[1:0] = d[1:0];
  always_comb s[3:2] = d[3:2];
endmodule
