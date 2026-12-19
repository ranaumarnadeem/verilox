// @test: codegen
// @desc: reading an input port of a child connected to an expression reads that expression at the port's width
// @lrm: VLX-RTLIL, 23.6, 23.3.2
// @top: top
// @expect: warning
// @diag: W-PORT-WIDTH
module leaf (input logic [3:0] a, input logic signed [5:0] s, output logic [3:0] y);
  assign y = ~a ^ s[3:0];
endmodule

module top (input logic [3:0] a, c, input logic signed [2:0] k,
            output logic [3:0] y, z, output logic [5:0] w);
  leaf u (.a(a + c), .s(k), .y(y));
  assign z = u.a ^ {c[1:0], c[3:2]};
  assign w = u.s;
endmodule
