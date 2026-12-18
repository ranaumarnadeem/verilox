// @test: dataflow
// @desc: a member of a function result and a select of a concatenation keep their dependencies
// @lrm: VLX-DATAFLOW, 7.2.1, 11.4.12, 11.5.1
// @top: top
module top (input logic [3:0] a, b, input logic [1:0] i, output logic [1:0] y, z);
  typedef struct packed {logic [1:0] hi, lo;} pair_t;
  function automatic pair_t swap(input pair_t p);
    return '{hi: p.lo, lo: p.hi};
  endfunction
  assign y = swap(a).hi;
  assign z = {a, b}[i+:2];
endmodule
