// @test: elab
// @desc: u.inner, g[1].r and top.u.inner resolve to 4-bit signals inside an instance and a generate scope
// @lrm: 23.6
// @top: top
module leaf (input logic [3:0] a, output logic [3:0] y);
  logic [3:0] inner;
  assign inner = ~a;
  assign y = inner;
endmodule

module top (input logic [3:0] a, output logic [3:0] y, y_down, y_gen, y_abs);
  leaf u (.a(a), .y(y));
  for (genvar i = 0; i < 2; i++) begin : g
    logic [3:0] r;
    assign r = a + 4'(i);
  end
  assign y_down = u.inner;
  assign y_gen  = g[1].r;
  assign y_abs  = top.u.inner;
endmodule
