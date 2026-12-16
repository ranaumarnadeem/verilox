// @test: parse
// @desc: a parameter of a named type with packed dimensions, next to one with unpacked dimensions
// @lrm: 6.20.1, 7.4.1
package p;
  typedef struct packed {logic [3:0] e; logic [3:0] m;} enc_t;
  localparam enc_t [0:1] ENC = '{'{1, 2}, '{3, 4}};
  localparam int TAB [0:1] = '{5, 6};
endpackage
