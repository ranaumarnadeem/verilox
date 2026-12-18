// @test: elab
// @desc: a default item applies to every element of every unpacked dimension and to each struct member, unless its type matches the element
// @lrm: 10.9.1, 10.9.2
// @top: top
module top;
  typedef struct packed { logic v; logic [1:0] s; } e_t;
  typedef struct packed { e_t a; logic [3:0] b; } n_t;
  localparam logic [2:0] P [1:0][1:0] = '{default: 3'b101};
  localparam e_t A [1:0] = '{default: 3'b110};
  localparam logic [1:0][2:0] B = '{default: 3'b110};
  localparam n_t C = '{default: 4'b1110};
  localparam e_t E = 3'b110;
  localparam e_t D [1:0] = '{default: E};
  localparam e_t Z [1:0][1:0] = '{default: '0};
endmodule
