// @test: elab
// @desc: equal constant function calls in different instances see each instance's parameters
// @lrm: 13.4.3
// @top: top
module leaf #(parameter int W = 1) (output logic [7:0] y);
  function automatic int add_w(input int n);
    return n + W;
  endfunction

  localparam int P = add_w(1);
  assign y = 8'(P);
endmodule

module top (output logic [7:0] a, b, c);
  leaf #(.W(2)) u2 (.y(a));
  leaf #(.W(5)) u5 (.y(b));
  leaf #(.W(2)) v2 (.y(c));
endmodule
