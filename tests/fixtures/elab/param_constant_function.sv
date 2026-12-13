// @test: elab
// @desc: AW comes from a constant function with a loop: DEPTH 20 gives 5, DEPTH 16 gives 4
// @lrm: 13.4.3
// @top: top
module ram #(parameter int DEPTH = 16) (input logic [7:0] a, output logic [7:0] q);
  function automatic int addr_bits(input int n);
    int b = 0;
    while ((1 << b) < n) b++;
    return b;
  endfunction

  localparam int AW = addr_bits(DEPTH);
  logic [AW-1:0] addr;
  assign addr = a[AW-1:0];
  assign q = 8'(addr);
endmodule

module top (input logic [7:0] a, output logic [7:0] q20, q16);
  ram #(.DEPTH(20)) u20 (.a(a), .q(q20));  // 16 < 20 <= 32: AW = 5
  ram #(.DEPTH(16)) u16 (.a(a), .q(q16));  // exact power of two: AW = 4
endmodule
