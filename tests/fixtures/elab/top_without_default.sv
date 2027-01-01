// @test: elab
// @desc: a module whose parameter needs a value is no top module
// @lrm: 6.20.1, 23.3.1
// @top: auto
module needs #(parameter W) (output logic [W-1:0] y);
  assign y = '1;
endmodule
module needs_type #(parameter int N = 1, parameter type T) (output T y [N]);
endmodule
module has #(parameter W = 3, localparam X = W + 1) (output logic [X-1:0] y);
  needs #(X) u (.y);
endmodule
