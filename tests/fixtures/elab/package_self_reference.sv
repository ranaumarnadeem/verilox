// @test: elab
// @desc: a package names its own items through its scope; every width is 2
// @lrm: 26.3, 20.8.1
// @top: top
package p;
  localparam int N = 4;
  localparam int W = $clog2(p::N);
  typedef logic [p::W-1:0] t;
endpackage
module top (input p::t a, output logic [p::W-1:0] y);
  assign y = a;
endmodule
