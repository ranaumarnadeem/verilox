// @test: elab
// @desc: an undeclared name in a dimension, in a member of a structure type and in the value of a parameter is an error; declared names, member names in a pattern and constant function calls are not
// @lrm: 6.20.2, 6.18
// @top: top
// @expect: error
// @diag: E-UNDECLARED
module top #(parameter int W = 4) (input logic [W-1:0] a, output logic [W-1:0] y);
  localparam int P = NOPE + 2;
  logic [WIDE-1:0] r;
  typedef struct packed {
    logic [DEEP-1:0] hi;
    logic [W-1:0] lo;
  } pair_t;
  localparam pair_t K = '{hi: '0, lo: '1};
  function automatic int twice(int x);
    return 2 * x;
  endfunction
  logic [twice(W)-1:0] d;
  assign d = {a, a};
  assign y = d[W-1:0];
endmodule
