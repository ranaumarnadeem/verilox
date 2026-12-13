// @test: elab
// @desc: local W = 8 wins over wildcard-imported p::W = 4; D still comes from the import
// @lrm: 26.3
// @top: top
package p;
  localparam int W = 4;
  localparam int D = 3;
endpackage

module top (input logic [7:0] a, output logic [7:0] y, output logic [2:0] z);
  import p::*;
  localparam int W  = 8;
  localparam int PW = p::W;  // 4: an explicit scope still reaches the package
  logic [W-1:0] r;           // 8 bits
  logic [D-1:0] d;           // 3 bits, from p
  assign r = a;
  assign d = a[2:0];
  assign y = r;
  assign z = d;
endmodule
