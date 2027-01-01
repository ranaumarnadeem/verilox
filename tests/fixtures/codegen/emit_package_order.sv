// @test: codegen
// @desc: declarations outside modules and packages keep the order of the source, as they use each other
// @lrm: VLX-EMIT, 26.3, 3.12.1, 26.2
// @top: top
package first;
  typedef logic [3:0] part_t;
endpackage
import first::*;
typedef struct packed {part_t hi, lo;} pair_t;
package second;
  import first::part_t;
  function automatic part_t low(logic [7:0] v);
    return v[3:0];
  endfunction
endpackage
module top (input logic [7:0] a, output part_t y, z);
  pair_t p;
  assign p = a;
  assign y = p.hi;
  assign z = second::low(a);
endmodule
