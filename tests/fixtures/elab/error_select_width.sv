// @test: elab
// @desc: an indexed part-select whose width is zero or negative is an error, read or written; a positive width is not
// @lrm: 11.5.1, 7.4.3
// @top: top
// @expect: error
// @diag: E-SELECT-WIDTH
module top #(parameter int Z = 0) (input logic [7:0] a, output logic [7:0] y);
  localparam int N = -2;
  logic [7:0] t;
  assign t[4+:Z] = a[1+:Z];
  assign t[3:0] = a[7-:N];
  assign y = {a[4+:4], t[3-:4]};
endmodule
