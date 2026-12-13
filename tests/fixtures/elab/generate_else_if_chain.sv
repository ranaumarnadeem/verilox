// @test: elab
// @desc: an else-if chain is one construct: MODE 1 picks block b with no scope in between; MODE 3 the unnamed final else, genblk1
// @lrm: 27.5, 27.6
// @top: top
module sel #(parameter int MODE = 0) (input logic [3:0] a, output logic [3:0] y);
  if (MODE == 0) begin : b0
    assign y = a;
  end else if (MODE == 1) begin : b
    logic [3:0] t;
    assign t = ~a;
    assign y = t;
  end else if (MODE == 2) begin : c
    assign y = a << 1;
  end else begin
    logic [3:0] u;
    assign u = a >> 1;
    assign y = u;
  end
endmodule

module top (input logic [3:0] a, output logic [3:0] y1, y3);
  sel #(.MODE(1)) u1 (.a(a), .y(y1));
  sel #(.MODE(3)) u3 (.a(a), .y(y3));
endmodule
