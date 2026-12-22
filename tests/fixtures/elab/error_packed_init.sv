// @test: elab
// @desc: a default value on a member of a packed structure is an error; on a member of an unpacked structure it is not
// @lrm: 7.2.2
// @top: top
// @expect: error
// @diag: E-PACKED-INIT
module top (input logic [3:0] a, output logic [7:0] y);
  typedef struct packed {
    logic [3:0] hi = 4'h5;
    logic [3:0] lo;
  } bad_t;
  typedef struct {
    logic [3:0] hi = 4'h5;
    logic [3:0] lo;
  } good_t;
  bad_t b;
  good_t g;
  assign b = {a, a};
  assign y = b;
endmodule
