// @test: codegen
// @desc: enum next and prev become a chain of comparisons with the enum values; first, last and num are constants
// @lrm: VLX-RTLIL, 6.19.5
// @top: top
module top (input logic clk, rst, input bit [2:0] b, output logic [1:0] y, output bit [2:0] q, output int c);
  typedef enum logic [1:0] {A = 0, B = 1, C = 3} e_t;
  typedef enum bit [2:0] {X = 1, Y = 2, Z = 4} t_t;
  e_t s;
  always_ff @(posedge clk)
    if (rst) s <= s.first();
    else s <= s.next();
  assign y = s;
  assign q = t_t'(b).prev(4);
  assign c = s.num() + s.last();
endmodule
