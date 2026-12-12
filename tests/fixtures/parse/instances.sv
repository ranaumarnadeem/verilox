// @test: parse
// @desc: named and positional parameter/port connections, implicit .name, instance arrays
// @lrm: 23.3.2, 23.3.3.5
module leaf #(parameter int W = 1) (input logic [W-1:0] a, output logic [W-1:0] y);
  assign y = ~a;
endmodule

module m (input logic [3:0] a, output logic [3:0] y0, y1, y2, y3);
  logic [3:0] y;
  leaf #(.W(4)) u_named (.a(a), .y(y0));
  leaf #(4)     u_pos   (a, y1);
  leaf #(.W(4)) u_dot   (.a, .y);
  leaf          u_arr [3:0] (.a(a), .y(y3));
  assign y2 = y;
endmodule
