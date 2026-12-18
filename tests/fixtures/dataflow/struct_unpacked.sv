// @test: dataflow
// @desc: the elements of an array member of an unpacked struct do not overlap, also through a port and a pattern
// @lrm: VLX-DATAFLOW, 7.2, 10.9.2
// @top: top
package p;
  typedef struct packed {logic v; logic [2:0] d;} req_t;
endpackage
module leaf (input p::req_t r, output logic [2:0] o);
  assign o = r.v ? r.d : '0;
endmodule
module top (input logic [3:0] a, b, output logic [3:0] y, output logic [2:0] z);
  struct {
    logic [1:0] x;
    logic [3:0] e [2];
  } s;
  always_comb begin
    s.x = a[1:0];
    s.e[0] = b;
    s.e[1] = a;
  end
  assign y = s.e[1] ^ {s.x, 2'b0};
  leaf u (.r('{v: a[0], d: b[2:0]}), .o(z));
endmodule
