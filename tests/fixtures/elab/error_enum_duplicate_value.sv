// @test: elab
// @desc: GREEN auto-increments to 2, which BLUE also claims: an error; ok_t and the assigns still elaborate
// @lrm: 6.19
// @top: top
// @expect: error
// @diag: E-ENUM-DUP
module top (output logic [1:0] y, z);
  typedef enum logic [1:0] {RED = 2'd1, GREEN, BLUE = 2'd2} bad_t;
  typedef enum logic [1:0] {OFF, ON} ok_t;
  assign y = BLUE;
  assign z = ON;
endmodule
