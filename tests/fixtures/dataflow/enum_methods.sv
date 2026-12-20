// @test: dataflow
// @desc: enum methods: first, last and num are constants, next and prev select the value that follows or precedes
// @lrm: VLX-DATAFLOW, 6.19.5
// @top: top
module top (input logic [1:0] a, output logic [1:0] n, p, f, l, output int c);
  typedef enum logic [1:0] {A = 0, B = 1, C = 3} e_t;
  e_t s;
  assign s = e_t'(a);
  assign n = s.next();
  assign p = s.prev(2);
  assign f = s.first();
  assign l = s.last;
  assign c = s.num();
endmodule
