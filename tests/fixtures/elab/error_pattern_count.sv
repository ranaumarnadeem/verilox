// @test: elab
// @desc: a positional assignment pattern with more or fewer values than the array has elements or the structure has members is an error; matching counts, replication and default are not
// @lrm: 10.9.1, 10.9.2
// @top: top
// @expect: error
// @diag: E-PATTERN-COUNT
module top (input logic [7:0] a, output logic [7:0] y);
  typedef struct {
    logic [7:0] lo;
    logic [7:0] hi;
  } pair_t;
  pair_t two[1:0] = '{0, 0, 1, 1};
  pair_t one = '{a, a, a};
  logic [7:0] m[3:0] = '{a, a, a};
  pair_t ok1 = '{a, 8'd1};
  logic [7:0] ok2[3:0] = '{4{a}};
  logic [7:0] ok3[3:0] = '{default: a};
  pair_t ok4[1:0] = '{'{a, a}, '{a, a}};
  assign y = ok1.lo ^ ok2[0] ^ ok3[1] ^ ok4[0].hi;
endmodule
