// @test: elab
// @desc: an integer, an arithmetic result, a value of another enum type, a compound assignment and ++ on an enum variable are errors without a cast
// @lrm: 6.19.3, 6.19.4
// @top: top
// @expect: error
// @diag: E-ENUM-ASSIGN
module top (input logic [1:0] d, output logic [1:0] y);
  typedef enum logic [1:0] {A, B, C} abc_t;
  typedef enum logic [1:0] {X, Y, Z} xyz_t;
  abc_t s, t, u, v, w;
  always_comb begin
    s = 1;
    t = A + 1;
    u = X;
    v = B;
    v += 1;
    w = C;
    w++;
  end
  assign y = s ^ t ^ u ^ v ^ w;
endmodule
