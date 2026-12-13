// @test: dataflow
// @desc: p.hi drives p[7:4] from a and p.lo drives p[3:0] from b; disjoint field drivers are not a conflict
// @lrm: VLX-DATAFLOW, 7.2
// @top: top
typedef struct packed {
  logic [3:0] hi;
  logic [3:0] lo;
} pair_t;

module top (input logic [3:0] a, b, output pair_t p);
  assign p.hi = a;
  assign p.lo = b;
endmodule
