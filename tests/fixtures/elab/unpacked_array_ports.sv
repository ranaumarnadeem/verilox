// @test: elab
// @desc: unpacked array ports connect by position, not index: v[0] gets a[2], so s = {a[2], a[1], a[0]}
// @lrm: 7.4, 23.3.3
// @top: top
module pack3 (input logic [3:0] v [3], output logic [11:0] s, output logic [3:0] o [3]);
  assign s = {v[0], v[1], v[2]};
  assign o = v;
endmodule

module top (input logic [3:0] a [2:0], output logic [11:0] s, output logic [3:0] b [1:3]);
  pack3 u (.v(a), .s(s), .o(b));  // b[1] gets o[0], which is a[2]
endmodule
