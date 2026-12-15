// @test: elab
// @desc: chain instantiates itself with a smaller N, a parameter declared in the module body, until N is 0
// @lrm: 23.10, 27.5
// @top: top
module chain (a, y);
  parameter N = 2;
  input a;
  output y;
  generate
    if (N > 0) begin : g
      wire t;
      chain #(.N(N - 1)) u (.a(a), .y(t));
      assign y = ~t;
    end else begin : g
      assign y = a;
    end
  endgenerate
endmodule

module top (input a, output y0, y1);
  chain      u0 (.a(a), .y(y0));
  chain #(3) u1 (.a(a), .y(y1));
endmodule
